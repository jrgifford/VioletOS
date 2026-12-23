// Native macOS Settings → Models UI and accessibility for Violet Agent.
// One row per thing you can use: what it is, what it does, its measured Disk and RAM, and one
// trailing slot that holds either its state or the one action it needs. The five speech models
// install and run as one unit, so they are one row with one Disk and RAM total; the models
// themselves sit behind its disclosure. A row's Disk and RAM come from the resource snapshot by
// model id, so a model that gains measurements later shows them with no change here.
import AppKit
import SwiftUI

// MARK: - LocalModelState Visual Helpers

extension LocalModelState {
    var dotColor: Color {
        switch self {
        case .running: return .green
        case .ready: return Color(red: 0.25, green: 0.56, blue: 0.34)
        case .starting, .downloading: return TileWall.signal
        case .unavailable: return .red
        case .paused, .off: return TileWall.muted.opacity(0.45)
        }
    }
}

// MARK: - VoiceOver Announcements

private enum LocalModelsAccessibilityAnnouncer {
    @MainActor
    static func announce(_ message: String) {
        let trimmed = message.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        let target: Any = NSApp.mainWindow ?? (NSApp as Any)
        NSAccessibility.post(
            element: target,
            notification: .announcementRequested,
            userInfo: [
                .announcement: trimmed,
                .priority: NSAccessibilityPriorityLevel.high.rawValue,
            ]
        )
    }
}

// MARK: - Actions Closure Bundle

struct LocalModelsViewActions {
    var onAction: (LocalModelAction) -> Void
    var onInstallModel: (String) -> Void
    var onInstallAll: () -> Void
    var onCancelInstall: (String?) -> Void
    var onResumeInstall: (String) -> Void
    var onRetryInstall: (String) -> Void
    var onStartModel: (String) -> Void
    var canChooseBuilder: Bool
    var defaultCloudName: String = "ChatGPT"
    var onRefresh: () -> Void
}

// MARK: - Inline Progress Bar

private struct LocalModelProgressBar: View {
    let progress: ModelInstallProgress?
    let indeterminate: Bool
    let accessibilityLabel: String

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var fraction: Double? {
        guard !indeterminate else { return nil }
        return progress?.fraction
    }

    private var metricsText: String? {
        guard let progress else { return nil }
        var parts: [String] = []
        if let percent = progress.percent {
            parts.append("\(percent)%")
        }
        if let bytes = progress.formattedBytes {
            parts.append(bytes)
        }
        if let speed = progress.formattedSpeed {
            parts.append(speed)
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let fraction {
                GeometryReader { geo in
                    Capsule()
                        .fill(Violet.ink.opacity(0.10))
                        .overlay(alignment: .leading) {
                            Capsule()
                                .fill(Violet.live)
                                .frame(width: max(4, geo.size.width * min(max(fraction, 0), 1)))
                                .animation(reduceMotion ? nil : Violet.spring, value: fraction)
                        }
                }
                .frame(height: 4)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(accessibilityLabel)
                .accessibilityValue(metricsText ?? "\(Int((fraction * 100).rounded()))%")
            } else if reduceMotion {
                Capsule()
                    .fill(Violet.ink.opacity(0.12))
                    .overlay(alignment: .leading) {
                        Capsule()
                            .fill(Violet.inkSoft.opacity(0.45))
                            .frame(width: 48)
                    }
                    .frame(height: 4)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(accessibilityLabel)
                    .accessibilityValue("In progress")
            } else {
                ProgressView()
                    .progressViewStyle(.linear)
                    .controlSize(.small)
                    .tint(Violet.live)
                    .accessibilityLabel(accessibilityLabel)
                    .accessibilityValue("In progress")
            }

            if let metricsText {
                Text(metricsText)
                    .font(Violet.text(11.5).monospacedDigit())
                    .foregroundStyle(Violet.inkSoft)
                    .lineLimit(1)
            }
        }
    }
}

// MARK: - Shared Pieces (also used by the ChatGPT row in Settings)

enum ModelsLayout {
    /// below this width a row stacks its Disk and RAM under its text
    static let compactBelow: CGFloat = 500
    static let inset: CGFloat = 14
    static var radius: CGFloat { Look.current == .violet ? 8 : 14 }
}

extension View {
    /// The tile a set of model rows stands on.
    func modelsTile() -> some View {
        background(Violet.fill, in: RoundedRectangle(cornerRadius: ModelsLayout.radius, style: .continuous))
    }
}

/// A section's name on the Models page: "ChatGPT account", "On this Mac".
struct ModelsSectionHeading: View {
    let title: String
    init(_ title: String) { self.title = title }
    var body: some View {
        Text(title)
            .font(Violet.text(13).weight(.medium))
            .foregroundStyle(Violet.ink)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A state said in the trailing slot: a word, with a green dot when the thing can be used now.
struct ModelsStateWord: View {
    let text: String
    var ready = false
    var body: some View {
        HStack(spacing: 6) {
            if ready {
                Circle().fill(LocalModelState.ready.dotColor).frame(width: 7, height: 7)
            }
            Text(text)
                .font(Violet.text(13))
                .foregroundStyle(Violet.inkSoft)
                .lineLimit(1)
        }
        .fixedSize()
    }
}

/// A cloud account row (ChatGPT or Google Antigravity): connected, or the key that connects it.
struct ModelsAccountRow: View {
    var title: String = "ChatGPT"
    var subtitle: String = "Harder questions and app builds, on your ChatGPT plan"
    var subtitleIsProblem: Bool = false
    let connected: Bool
    var isDefault: Bool = false
    var makeDefault: (() -> Void)? = nil
    let connect: (() -> Void)?
    var installTitle: String = "Install"
    var installHint: String? = nil
    var install: (() -> Void)? = nil
    var signOut: (() -> Void)? = nil

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(Violet.text(15).weight(.medium))
                    .foregroundStyle(Violet.ink)
                Text(subtitle)
                    .font(Violet.text(13))
                    .foregroundStyle(subtitleIsProblem ? Violet.problemInk : Violet.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(title), \(subtitle.lowercased())")
            .accessibilityValue(connected ? (isDefault ? "Connected, default" : "Connected") : "Not connected")

            if connected {
                ModelsStateWord(text: isDefault ? "Default" : "Connected", ready: true)
                    .accessibilityHidden(true)
                if !isDefault, let makeDefault {
                    Button("Set default", action: makeDefault)
                        .buttonStyle(Pill(kind: .raised, height: 28))
                        .fixedSize()
                        .accessibilityLabel("Set \(title) as default cloud agent")
                }
                if let signOut {
                    Button("Sign out", action: signOut)
                        .buttonStyle(Pill(kind: .raised, height: 28))
                        .fixedSize()
                        .accessibilityLabel("Sign out of \(title)")
                }
            } else if connect == nil, let install {
                Button(installTitle, action: install)
                    .buttonStyle(Pill(kind: .dark, height: 28))
                    .fixedSize()
                    .accessibilityLabel("\(installTitle) \(title)")
                    .accessibilityHint(installHint ?? "Opens the \(title) installation instructions in your browser")
            } else {
                Button("Connect") { connect?() }
                    .buttonStyle(Pill(kind: .dark, height: 28))
                    .fixedSize()
                    .disabled(connect == nil)
                    .accessibilityLabel("Connect \(title)")
                    .accessibilityHint("Signs in with your \(title) account")
            }
        }
        .padding(.horizontal, ModelsLayout.inset)
        .padding(.vertical, 11)
        .frame(minHeight: 56)
        .modelsTile()
    }
}

// MARK: - Row Model

/// One of the models inside a unit (the five speech models), listed under its row.
private struct ModelRowPart: Identifiable {
    let id: String
    let name: String
    let purpose: String?
    let diskBytes: Int64?
}

/// What a row shows, gathered from the inventory entry, the installer and the resource monitor.
private struct ModelRowItem: Identifiable {
    /// the row's identity in the list
    let id: String
    /// the model id its actions go to
    let targetID: String
    let name: String
    let purpose: String?
    let state: LocalModelState
    let activeTask: String?
    let detail: String?
    let action: LocalModelAction?
    let install: ModelInstallState?
    /// the installer installs this row itself (Inkling, the speech unit); other rows only borrow its actions
    let tracked: Bool
    let diskBytes: Int64?
    let ram: ModelRAMUsage?
    let tooltip: String
    /// installed by something outside the installer (the Locomo plugin)
    let externallyInstalling: Bool
    /// the model being fetched now, when the row stands for several
    var activeItemName: String? = nil
    var waitingDetail: String? = nil
    var parts: [ModelRowPart] = []

    var resourceTexts: [String] {
        var out: [String] = []
        if let diskBytes, diskBytes > 0 { out.append("Disk \(ModelByteFormat.compact(diskBytes))") }
        switch ram {
        case .measured(let bytes) where bytes > 0: out.append("RAM \(ModelByteFormat.compact(bytes))")
        case .unknown: out.append("RAM —")
        default: break
        }
        return out
    }

    var spokenResources: [String] {
        var out: [String] = []
        if let diskBytes, diskBytes > 0 { out.append("Disk \(ModelByteFormat.compact(diskBytes))") }
        switch ram {
        case .measured(let bytes) where bytes > 0:
            out.append(parts.isEmpty ? "RAM \(ModelByteFormat.compact(bytes))"
                                     : "RAM \(ModelByteFormat.compact(bytes)) for all \(parts.count) models together")
        case .unknown: out.append(ModelRAMUsage.unknown.accessibilityLabel)
        default: break
        }
        return out
    }
}

private struct ModelRowButton {
    let title: String
    /// the one dark key: what gets a stopped install going again
    var primary = false
    let label: String
    let hint: String
    var disabled = false
    let run: () -> Void
}

/// A row's face: the line under its name, and its trailing slot (a state word or one key, never both).
private struct ModelRowFace {
    var line: String?
    var lineIsProblem = false
    var word: String?
    var wordIsReady = false
    /// the state as VoiceOver says it
    var spoken: String
    var button: ModelRowButton?
    var bar = false
    var indeterminate = true
}

extension ModelRowItem {
    private var phase: ModelInstallPhase { install?.phase ?? .idle }

    private var nonEmptyDetail: String? {
        guard let detail, !detail.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return detail
    }

    /// What to say when the row is off and nothing here can change that.
    private var restingLine: String? {
        switch (id, state) {
        case ("violet-shield", .off): return "Turn on in the phone's Settings › Phone Link"
        case ("handset-dictation", .off): return "Asks for permission the first time you dictate"
        case ("phone-app-llm", .paused): return "Off for this phone"
        case ("phone-app-llm", .unavailable): return Self.needsInkling
        case ("local-builder", .off) where detail?.hasPrefix("Inactive") == true:
            return detail?.contains("Antigravity") == true ? "Builds go to Google Antigravity" : "Builds go to ChatGPT"
        case ("local-builder", _): return Self.needsInkling
        default: return nonEmptyDetail ?? purpose
        }
    }

    private var pausedLine: String {
        guard let progress = install?.progress, let percent = progress.percent else { return "Paused" }
        if let bytes = progress.formattedBytes { return "Paused at \(percent)% · \(bytes)" }
        return "Paused at \(percent)%"
    }

    func face(_ actions: LocalModelsViewActions) -> ModelRowFace {
        if let waitingDetail, state != .ready && state != .running {
            return ModelRowFace(line: waitingDetail, word: "Waiting", spoken: "Waiting")
        }
        if externallyInstalling {
            return ModelRowFace(line: nonEmptyDetail ?? "Installing…", spoken: "Installing", bar: true)
        }
        switch phase {
        case .queued:
            return ModelRowFace(line: "Waiting to install", spoken: "Queued", button: cancelButton(actions))
        case .preparing:
            return ModelRowFace(line: "Preparing…", spoken: "Preparing", button: cancelButton(actions), bar: true)
        case .downloading:
            return ModelRowFace(line: activeItemName.map { "Downloading \($0)" } ?? "Downloading…", spoken: "Downloading",
                                button: cancelButton(actions), bar: true,
                                indeterminate: install?.progress?.fraction == nil)
        case .verifying:
            return ModelRowFace(line: "Verifying…", spoken: "Verifying", button: cancelButton(actions), bar: true)
        case .installing:
            return ModelRowFace(line: "Installing…", spoken: "Installing", button: cancelButton(actions), bar: true)
        case .cancelling:
            return ModelRowFace(line: "Cancelling…", spoken: "Cancelling", button: cancelButton(actions, disabled: true))
        case .failed(let reason):
            let said = [install?.errorMessage, reason].compactMap { $0 }.first { !$0.isEmpty } ?? "The installation failed."
            let kept = install?.hasResumableData == true
            return ModelRowFace(
                line: kept ? "\(said) The download so far is kept." : said, lineIsProblem: true, spoken: "Failed",
                button: ModelRowButton(title: "Retry", primary: true, label: "Retry \(name)",
                                       hint: kept ? "Tries again and continues the download from where it stopped" : "Tries installing \(name) again",
                                       run: { actions.onRetryInstall(targetID) }))
        case .cancelled:
            return install?.canResume == true ? pausedFace(actions) : missingFace(actions)
        case .readyToStart:
            return installedFace(actions, startable: true)
        case .readyToUse:
            return installedFace(actions, startable: false)
        case .idle:
            return idleFace(actions)
        }
    }

    private func cancelButton(_ actions: LocalModelsViewActions, disabled: Bool = false) -> ModelRowButton? {
        guard disabled || install?.canCancel == true else { return nil }
        return ModelRowButton(title: "Cancel", label: "Cancel \(name)", hint: "Stops the installation and keeps what has downloaded",
                              disabled: disabled, run: { actions.onCancelInstall(targetID) })
    }

    private var readyFace: ModelRowFace {
        let spoken: String
        if state == .running { spoken = activeTask.map { "In use, \($0)" } ?? "In use" } else { spoken = "Ready" }
        return ModelRowFace(line: purpose, word: "Ready", wordIsReady: true, spoken: spoken)
    }

    private func missingFace(_ actions: LocalModelsViewActions) -> ModelRowFace {
        ModelRowFace(line: purpose, spoken: "Not installed",
                     button: ModelRowButton(title: "Install", label: "Install \(name)", hint: "Downloads and installs \(name)",
                                            run: { actions.onInstallModel(targetID) }))
    }

    private func pausedFace(_ actions: LocalModelsViewActions) -> ModelRowFace {
        ModelRowFace(line: pausedLine, spoken: "Paused",
                     button: ModelRowButton(title: "Resume", primary: true, label: "Resume \(name)",
                                            hint: "Continues the download from where it stopped",
                                            run: { actions.onResumeInstall(targetID) }))
    }

    private func startButton(_ actions: LocalModelsViewActions, title: String = "Start") -> ModelRowButton {
        ModelRowButton(title: title, label: "\(title) \(name)", hint: "Starts \(name) so it is ready to use",
                       run: { actions.onStartModel(targetID) })
    }

    private func offFace(line: String? = nil) -> ModelRowFace {
        let said = line ?? restingLine
        let word = state == .paused ? "Paused" : state == .unavailable ? "Unavailable" : "Off"
        // "Needs Inkling 2 Mini" already says why it cannot be used: no second word for it
        return ModelRowFace(line: said, word: said == Self.needsInkling ? nil : word, spoken: word)
    }

    private static let needsInkling = "Needs Inkling 2 Mini"

    /// Installed. Usable, starting, or stopped with the key that starts it.
    private func installedFace(_ actions: LocalModelsViewActions, startable: Bool) -> ModelRowFace {
        let canStart = startable && (action == .startVoiceModels || action == .retryInkling)
        switch state {
        case .running, .ready:
            return readyFace
        case .starting:
            return ModelRowFace(line: purpose, word: "Starting…", spoken: "Starting")
        case .unavailable where nonEmptyDetail != nil:
            // it is on disk and did not start: say why, and offer the start again
            var face = ModelRowFace(line: nonEmptyDetail, lineIsProblem: true, spoken: "Did not start")
            if canStart { face.button = startButton(actions, title: "Retry") } else { face.word = "Unavailable" }
            return face
        case .paused:
            return offFace()
        default:
            if canStart {
                return ModelRowFace(line: purpose, spoken: "Installed, not running", button: startButton(actions))
            }
            return startable ? offFace() : readyFace
        }
    }

    /// The installer has nothing to say: the inventory's own state and action decide.
    private func idleFace(_ actions: LocalModelsViewActions) -> ModelRowFace {
        switch state {
        case .running, .ready:
            return readyFace
        case .starting:
            return ModelRowFace(line: purpose, word: "Starting…", spoken: "Starting")
        case .downloading:
            return ModelRowFace(line: nonEmptyDetail ?? "Downloading…", spoken: "Downloading", bar: true)
        case .paused:
            return offFace()
        case .unavailable, .off:
            break
        }
        guard let action else { return offFace() }
        if tracked {
            switch action {
            case .installInkling, .installVoiceModels:
                return install?.canResume == true ? pausedFace(actions) : missingFace(actions)
            case .startVoiceModels:
                return ModelRowFace(line: purpose, spoken: "Installed, not running", button: startButton(actions))
            case .retryInkling:
                if state == .off {
                    return ModelRowFace(line: purpose, spoken: "Installed, not running", button: startButton(actions))
                }
                return ModelRowFace(line: nonEmptyDetail ?? purpose, lineIsProblem: nonEmptyDetail != nil, spoken: "Did not start",
                                    button: startButton(actions, title: "Retry"))
            case .installLocomo, .importInkling, .openInklingFolder:
                break
            }
        }
        switch action {
        case .installLocomo:
            let failed = state == .unavailable && nonEmptyDetail != nil
            return ModelRowFace(
                line: failed ? nonEmptyDetail : purpose, lineIsProblem: failed, spoken: failed ? "Failed" : "Not installed",
                button: ModelRowButton(title: failed ? "Retry" : "Install", primary: failed,
                                       label: "\(failed ? "Retry" : "Install") \(name)", hint: "Installs the optional \(name) plugin",
                                       run: { actions.onAction(.installLocomo) }))
        case .importInkling, .openInklingFolder:
            return ModelRowFace(line: purpose, spoken: "Off",
                                button: ModelRowButton(title: action.label, label: "\(action.label) \(name)", hint: "",
                                                       run: { actions.onAction(action) }))
        case .installInkling, .retryInkling, .installVoiceModels, .startVoiceModels:
            // a row that only depends on Inkling: Inkling's own row holds the key
            return offFace(line: Self.needsInkling)
        }
    }
}

// MARK: - Model Row

private struct ModelRowView: View {
    let item: ModelRowItem
    let compact: Bool
    let actions: LocalModelsViewActions
    @Binding var partsShown: Bool
    @AppStorage(AppBuilderChoice.preferenceKey, store: AgentIsolation.defaults) private var localBuilds = false

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var showsBuilderSwitch: Bool { item.id == "local-builder" && actions.canChooseBuilder }

    private var rowFace: ModelRowFace {
        guard showsBuilderSwitch else { return item.face(actions) }
        let line: String
        if !localBuilds { line = "New builds go to \(actions.defaultCloudName)" }
        else if item.action == .installInkling { line = "Install Inkling 2 Mini to build locally" }
        else if item.state == .unavailable { line = "Check Inkling 2 Mini to build locally" }
        else { line = "New builds use Inkling 2 Mini on this Mac" }
        return ModelRowFace(line: line, spoken: line)
    }

    var body: some View {
        let face = rowFace
        VStack(alignment: .leading, spacing: 9) {
            HStack(alignment: .center, spacing: 12) {
                words(face)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if !compact, !item.resourceTexts.isEmpty {
                    resources
                }
                if showsBuilderSwitch {
                    Toggle("Local App Builder", isOn: $localBuilds)
                        .toggleStyle(.switch)
                        .labelsHidden()
                        .help("Use Inkling 2 Mini for new app builds on this Mac. Chat stays on your selected assistant.")
                        .onChange(of: localBuilds) { _, _ in actions.onRefresh() }
                } else {
                    slot(face)
                }
            }
            if face.bar {
                LocalModelProgressBar(progress: item.install?.progress, indeterminate: face.indeterminate,
                                      accessibilityLabel: "\(item.name) progress")
            }
            if partsShown, !item.parts.isEmpty {
                partsList
            }
        }
        .padding(.horizontal, ModelsLayout.inset)
        .padding(.vertical, 11)
        .frame(minHeight: 56)
        .contentShape(Rectangle())
        .help(item.tooltip)
    }

    // the name, the line under it and, in a narrow window, Disk and RAM under that
    @ViewBuilder
    private func words(_ face: ModelRowFace) -> some View {
        let label = [item.name, item.purpose].compactMap { $0 }.joined(separator: ", ")
        let value = spokenValue(face)
        VStack(alignment: .leading, spacing: 2) {
            if item.parts.isEmpty {
                nameText
            } else {
                Button {
                    if reduceMotion { partsShown.toggle() } else { withAnimation(Violet.spring) { partsShown.toggle() } }
                } label: {
                    HStack(spacing: 5) {
                        nameText
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(Violet.inkFaint)
                            .rotationEffect(.degrees(partsShown ? 90 : 0))
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(label)
                .accessibilityValue("\(value), \(partsShown ? "models shown" : "models hidden")")
                .accessibilityHint("Shows or hides the \(item.parts.count) models it is made of")
            }
            if let line = face.line {
                Text(line)
                    .font(Violet.text(13))
                    .foregroundStyle(face.lineIsProblem ? Violet.problemInk : Violet.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityHidden(!item.parts.isEmpty)
            }
            if compact, !item.resourceTexts.isEmpty {
                resources.padding(.top, 1)
            }
        }
        .modifier(RowWordsAccessibility(combined: item.parts.isEmpty, label: label, value: value))
    }

    private var nameText: some View {
        Text(item.name)
            .font(Violet.text(15).weight(.medium))
            .foregroundStyle(Violet.ink)
            .fixedSize(horizontal: false, vertical: true)
    }

    private var resources: some View {
        Text(item.resourceTexts.joined(separator: " · "))
            .font(Violet.text(12.5).monospacedDigit())
            .foregroundStyle(Violet.inkFaint)
            .lineLimit(1)
            .fixedSize()
            // said with the row
            .accessibilityHidden(true)
    }

    @ViewBuilder
    private func slot(_ face: ModelRowFace) -> some View {
        if let button = face.button {
            Button(button.title, action: button.run)
                .buttonStyle(Pill(kind: button.primary ? .dark : .raised, height: 28))
                .fixedSize()
                .disabled(button.disabled)
                .accessibilityLabel(button.label)
                .accessibilityHint(button.hint)
        } else if let word = face.word {
            ModelsStateWord(text: word, ready: face.wordIsReady)
                .accessibilityHidden(true)
        }
    }

    private var partsList: some View {
        VStack(alignment: .leading, spacing: 7) {
            ForEach(item.parts) { part in
                HStack(alignment: .firstTextBaseline, spacing: 10) {
                    Group {
                        if let purpose = part.purpose {
                            Text(part.name).foregroundStyle(Violet.ink) + Text(" · \(purpose)").foregroundStyle(Violet.inkSoft)
                        } else {
                            Text(part.name).foregroundStyle(Violet.ink)
                        }
                    }
                    .font(Violet.text(13))
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    if let bytes = part.diskBytes, bytes > 0 {
                        Text(ModelByteFormat.compact(bytes))
                            .font(Violet.text(12.5).monospacedDigit())
                            .foregroundStyle(Violet.inkFaint)
                            .fixedSize()
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel([part.name, part.purpose].compactMap { $0 }.joined(separator: ", "))
                .accessibilityValue(part.diskBytes.flatMap { $0 > 0 ? "Disk \(ModelByteFormat.compact($0))" : nil } ?? "")
            }
        }
        .padding(.top, 9)
        .overlay(alignment: .top) { Rectangle().fill(Violet.line).frame(height: 1) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(item.name) models")
    }

    private func spokenValue(_ face: ModelRowFace) -> String {
        var out = [face.spoken]
        if let progress = item.install?.progress, face.bar || face.spoken == "Paused" {
            if let percent = progress.percent { out.append("\(percent) percent") }
            if let bytes = progress.formattedBytes { out.append(bytes) }
        }
        out.append(contentsOf: item.spokenResources)
        // the line says more than the purpose only when something is in the way
        if let line = face.line, line != item.purpose, face.spoken != "Paused" { out.append(line) }
        return out.joined(separator: ", ")
    }
}

/// A row's words as one element for VoiceOver; a row with a disclosure keeps its key as the element instead.
private struct RowWordsAccessibility: ViewModifier {
    let combined: Bool
    let label: String
    let value: String
    func body(content: Content) -> some View {
        if combined {
            content
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(label)
                .accessibilityValue(value)
        } else {
            content
        }
    }
}

// MARK: - Models List View

struct LocalModelsListView: View {
    let entries: [LocalModelEntry]
    let installSnapshot: ModelInstallSnapshot
    var resourceSnapshot: ModelResourceSnapshot = ModelResourceSnapshot()
    let actionMessage: String?
    let locomoInstalling: Bool
    let actions: LocalModelsViewActions

    var scrolls = true
    /// the section's name, standing on one line with Refresh ("On this Mac" in Settings)
    var heading: String? = nil

    @State private var width: CGFloat = 640
    @AppStorage("models.speechPartsShown") private var speechPartsShown = false

    private var speechDependencyWait: String? {
        if entries.contains(where: { $0.id == "bro-voice" && ($0.state == .ready || $0.state == .running || $0.state == .starting) }) {
            return nil
        }
        return LocalModelStartup.speechDependencyWait(installSnapshot)
    }

    private var compact: Bool { width < ModelsLayout.compactBelow }

    /// A fixed order, so nothing moves when a model starts: what you talk to first, then what builds on it.
    private var groups: [LocalModelCategoryGroup] {
        let order: [LocalModelCategory] = [.localVoice, .appBuilding, .safetyAndSystem, .music, .broVoice]
        return LocalModelsSummary(entries: entries).groupedByPurpose.sorted {
            (order.firstIndex(of: $0.category) ?? order.count) < (order.firstIndex(of: $1.category) ?? order.count)
        }
    }

    /// What a start, an import or the Locomo plugin has to say, when no row is saying it already.
    private var message: String? {
        guard let msg = actionMessage, !msg.isEmpty else { return nil }
        if installSnapshot.localVoiceGroup.phase.isActive { return nil }
        if case .failed = installSnapshot.localVoiceGroup.phase { return nil }
        return msg
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .center, spacing: 8) {
                if let heading { ModelsSectionHeading(heading) }
                Spacer(minLength: 0)
                Button {
                    actions.onRefresh()
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 12, weight: .medium))
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.borderless)
                .foregroundStyle(Violet.inkSoft)
                .help("Check again")
                .accessibilityLabel("Refresh models")
                .accessibilityHint("Checks what is installed and running")
            }

            if let message {
                Text(message)
                    .font(Violet.text(12.5))
                    .foregroundStyle(Violet.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 2)
            }

            if entries.isEmpty {
                Text("No models found on this Mac yet.")
                    .font(Violet.text(14))
                    .foregroundStyle(Violet.inkSoft)
                    .padding(.vertical, 8)
            } else if scrolls {
                ScrollView { groupList }
                    .frame(maxHeight: 460)
            } else {
                groupList
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .onChange(of: installSnapshot.lastAnnouncement?.id) { _, _ in
            if let message = installSnapshot.lastAnnouncement?.message {
                LocalModelsAccessibilityAnnouncer.announce(message)
            }
        }
    }

    private var groupList: some View {
        VStack(alignment: .leading, spacing: 18) {
            ForEach(groups) { group in
                groupSection(group)
            }
        }
    }

    private func groupSection(_ group: LocalModelCategoryGroup) -> some View {
        let rows = items(for: group)
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .center, spacing: 8) {
                Caps(title(for: group.category))
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 8)
                if group.category == .localVoice { installAllKey }
            }
            .padding(.horizontal, ModelsLayout.inset)
            .frame(minHeight: 26)

            VStack(spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.element.id) { index, item in
                    ModelRowView(item: item, compact: compact, actions: actions,
                                 partsShown: item.parts.isEmpty ? .constant(false) : $speechPartsShown)
                    if index < rows.count - 1 {
                        Rectangle().fill(Violet.line).frame(height: 1)
                            .padding(.leading, ModelsLayout.inset)
                    }
                }
            }
            .modelsTile()
        }
    }

    private func title(for category: LocalModelCategory) -> String {
        switch category {
        case .localVoice: return "Voice and chat"
        case .appBuilding: return "Apps"
        case .safetyAndSystem: return "Safety and dictation"
        case .music: return "Music"
        case .broVoice: return "OpenAI voice"
        }
    }

    /// One key for everything voice and chat needs, only while both Inkling and the speech models are missing;
    /// with one of them missing, its own row holds the key.
    @ViewBuilder
    private var installAllKey: some View {
        let scope = installSnapshot.installAllScope
        if scope.canInstall, scope.includesInkling, scope.includesSpeechStack {
            Button(scope.canResume ? "Resume all" : "Install all") { actions.onInstallAll() }
                .buttonStyle(Pill(kind: .dark, height: 26))
                .fixedSize()
                .accessibilityLabel(scope.canResume ? "Resume installing voice and chat" : "Install everything for voice and chat")
                .accessibilityHint(scope.scopeSubtitle)
        }
    }

    // MARK: rows

    private func items(for group: LocalModelCategoryGroup) -> [ModelRowItem] {
        let speech = group.entries.filter { Self.isSpeechPart($0) }
        var out: [ModelRowItem] = []
        var speechPlaced = false
        for entry in group.entries {
            if Self.isSpeechPart(entry) {
                // the five stand where the first of them stood
                if !speechPlaced, let unit = speechItem(speech) { out.append(unit) }
                speechPlaced = true
            } else {
                out.append(item(for: entry))
            }
        }
        return out
    }

    private static func isSpeechPart(_ entry: LocalModelEntry) -> Bool {
        ModelInstallUnit.speechStack.modelIDs.contains(entry.id)
    }

    private func item(for entry: LocalModelEntry) -> ModelRowItem {
        let usage = resourceSnapshot.entry(for: entry.id)
        var tips = [entry.identifier, entry.backend]
        if let task = entry.activeTask { tips.append(task) }
        if let detail = installSnapshot.state(for: entry.id)?.detail ?? entry.detail { tips.append(detail) }
        return ModelRowItem(
            id: entry.id,
            targetID: entry.id,
            name: entry.name,
            purpose: Self.purpose(for: entry.id),
            state: entry.state,
            activeTask: entry.activeTask,
            detail: entry.detail,
            action: entry.action,
            install: installSnapshot.state(for: entry.id),
            tracked: ModelInstallUnit.inkling.modelIDs.contains(entry.id),
            diskBytes: usage?.disk.bytes,
            ram: usage?.ram,
            tooltip: tips.joined(separator: " · "),
            externallyInstalling: locomoInstalling && entry.id == "locomo-music",
            waitingDetail: ModelInstallUnit.speechStack.modelIDs.contains(entry.id)
                ? speechDependencyWait : nil
        )
    }

    /// The five speech models as the one thing they are: one install, one process, one Disk and RAM total.
    private func speechItem(_ parts: [LocalModelEntry]) -> ModelRowItem? {
        guard let first = parts.first else { return nil }
        // the model the installer is working on (or failed on) speaks for the unit
        let lead = parts.max { Self.rank(installSnapshot.state(for: $0.id)?.phase) < Self.rank(installSnapshot.state(for: $1.id)?.phase) } ?? first
        let install = installSnapshot.state(for: lead.id)

        let states = parts.map(\.state)
        let state: LocalModelState
        if states.contains(.running) { state = .running }
        else if states.contains(.starting) { state = .starting }
        else if states.contains(.downloading) { state = .downloading }
        else if states.contains(.unavailable) { state = .unavailable }
        else if states.contains(.paused) { state = .paused }
        else if states.allSatisfy({ $0 == .ready }) { state = .ready }
        else { state = .off }
        let speaker = parts.first { $0.state == state } ?? first

        let disks = parts.compactMap { resourceSnapshot.entry(for: $0.id)?.disk.bytes }
        let rams = parts.compactMap { resourceSnapshot.entry(for: $0.id)?.ram }
        let ram: ModelRAMUsage?
        if let total = resourceSnapshot.sharedSpeechRAM, total > 0 {
            // one process holds all five: its footprint is the total
            ram = .measured(total)
        } else if rams.contains(.shared) || rams.contains(.unknown) {
            ram = .unknown
        } else {
            ram = nil
        }

        return ModelRowItem(
            id: "speech",
            targetID: lead.id,
            name: "Speech",
            purpose: "Hears you and speaks replies",
            state: state,
            activeTask: parts.first { $0.state == .running }?.activeTask,
            detail: speaker.detail,
            action: lead.action ?? first.action,
            install: install,
            tracked: true,
            diskBytes: disks.isEmpty ? nil : disks.reduce(0, +),
            ram: ram,
            tooltip: parts.map { "\($0.name): \($0.identifier)" }.joined(separator: "\n"),
            externallyInstalling: false,
            activeItemName: install?.phase == .downloading ? lead.name : nil,
            waitingDetail: speechDependencyWait,
            parts: parts.map {
                ModelRowPart(id: $0.id, name: $0.name, purpose: Self.purpose(for: $0.id),
                             diskBytes: resourceSnapshot.entry(for: $0.id)?.disk.bytes)
            }
        )
    }

    private static func rank(_ phase: ModelInstallPhase?) -> Int {
        switch phase {
        case .failed: return 9
        case .cancelling: return 8
        case .downloading: return 7
        case .installing: return 6
        case .verifying: return 5
        case .preparing: return 4
        case .queued: return 3
        case .cancelled: return 2
        case .idle, .readyToStart, .readyToUse, nil: return 0
        }
    }

    private static func purpose(for id: String) -> String? {
        switch id {
        case "inkling-llm": return "Answers and reasons"
        case "voice-vad": return "Detects speech"
        case "voice-asr-stream": return "Live transcription"
        case "voice-asr-final": return "Final transcript"
        case "voice-turn": return "Detects turn end"
        case "voice-tts": return "Speaks replies"
        case "local-builder": return "Builds apps without a cloud account"
        case "phone-app-llm": return "Answers apps on your phone"
        case "violet-shield": return "Safety checks for your phone"
        case "handset-dictation": return "Dictation for your phone"
        case "locomo-music": return "Makes music, an optional plugin"
        case "bro-voice": return "Live voice through Bro"
        default: return nil
        }
    }
}

// MARK: - Agent & Host Wrapper Views

struct AgentModelDetailsView: View {
    @ObservedObject var model: AgentModel

    var body: some View {
        LocalModelsListView(
            entries: model.localModels,
            installSnapshot: model.modelInstallSnapshot,
            resourceSnapshot: model.modelResourceSnapshot,
            actionMessage: model.modelActionMessage,
            locomoInstalling: model.locomoInstalling,
            actions: LocalModelsViewActions(
                onAction: model.performLocalModelAction,
                onInstallModel: model.installModel,
                onInstallAll: model.installAllLocalVoice,
                onCancelInstall: model.cancelInstall,
                onResumeInstall: model.resumeInstall,
                onRetryInstall: model.retryInstall,
                onStartModel: model.startModel,
                canChooseBuilder: !AppDelegate.shared.isLocalOnlyMode && (model.codexSignIn == .signedIn || model.antigravitySignIn == .signedIn),
                defaultCloudName: AppDelegate.shared.effectiveCloudProvider.displayName,
                onRefresh: { model.refreshLocalModels(forceProbe: true) }
            )
        )
        .onAppear {
            model.setModelsViewVisible(true)
            model.refreshLocalModels(forceProbe: true)
        }
        .onDisappear {
            model.setModelsViewVisible(false)
        }
    }
}

struct HostLocalModelsView: View {
    @ObservedObject var host: HostModel
    var scrolls = true
    var heading: String? = nil

    private var isInstallingLocomo: Bool {
        host.hostLocomoInstalling || host.tenants.values.contains(where: \.locomoInstalling)
    }

    var body: some View {
        LocalModelsListView(
            entries: host.localModels,
            installSnapshot: host.modelInstallSnapshot,
            resourceSnapshot: host.modelResourceSnapshot,
            actionMessage: host.modelActionMessage,
            locomoInstalling: isInstallingLocomo,
            actions: LocalModelsViewActions(
                onAction: host.performLocalModelAction,
                onInstallModel: host.installModel,
                onInstallAll: host.installAllLocalVoice,
                onCancelInstall: host.cancelInstall,
                onResumeInstall: host.resumeInstall,
                onRetryInstall: host.retryInstall,
                onStartModel: host.startModel,
                canChooseBuilder: !host.isLocalOnlyMode && (host.codexConnected || host.antigravitySignIn == .signedIn),
                defaultCloudName: host.effectiveCloudProvider.displayName,
                onRefresh: { host.refreshLocalModels(forceProbe: true) }
            ),
            scrolls: scrolls,
            heading: heading
        )
        .onAppear {
            host.setModelsViewVisible(true)
            host.refreshLocalModels(forceProbe: true)
        }
        .onDisappear {
            host.setModelsViewVisible(false)
        }
    }
}
