// The composer: what you write on top, on the same left edge as the conversation; under it one row of keys. On the
// left, + for files. On the right the model, dictation, and voice chat, which turns into send as soon as there is
// something to send (voice chat is only for an empty composer). Dictated words come in grey and italic until you
// stop; the microphone key is the only control. In voice chat the composer is the voice: what you say appears in it
// as you say it, and its row holds mute, what the agent is doing, and end.
import AppKit
import SwiftUI

/// How far text sits in from the composer's edge; the conversation's text sits the same distance in from the column.
let textInset: CGFloat = 18

struct Composer: View {
    let state: ConversationState
    var acceptsDraftWhileStarting: Bool = true
    @Binding var draft: String
    var focused: FocusState<Bool>.Binding
    @ObservedObject var dictation: Dictation
    @ObservedObject var voice: VoiceChat
    @Binding var files: [URL]
    @State private var dropping = false
    let send: () -> Void
    let queue: () -> Void
    let pickModel: (String) -> Void
    let addModel: () -> Void
    let toggleDictation: () -> Void

    private var empty: Bool { draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && files.isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !files.isEmpty {
                ScrollView(.horizontal) {
                    HStack(spacing: 6) {
                        ForEach(files, id: \.self) { url in FileChip(url: url) { withAnimation(Violet.spring) { files.removeAll { $0 == url } } } }
                    }
                    .padding(.horizontal, textInset - 8)
                }
                .scrollIndicators(.never)
                .transition(.resolve)
            }
            ZStack(alignment: .topLeading) {
                if voice.on {
                    // on an empty chat, what you say, as you say it (in a conversation it stands in the chat);
                    // while the agent speaks, a click stops it and it listens
                    Text(voiceLine).font(Violet.text(15.5)).italic().foregroundStyle(Violet.inkSoft)
                        .lineLimit(1...4)
                        .frame(maxWidth: .infinity, minHeight: 20, alignment: .leading)
                        .contentTransition(.opacity)
                        .animation(Violet.spring, value: voiceLine)
                        .contentShape(Rectangle())
                        .onTapGesture { voice.interrupt() }
                }
                TextField("", text: $draft,
                          prompt: Text(dictation.listening ? "Listening" : "").italic(dictation.listening),
                          axis: .vertical)
                    .textFieldStyle(.plain)
                    .accessibilityLabel("Message")
                    .accessibilityIdentifier("composer.input")
                    .font(Violet.text(15.5))
                    .italic(dictation.listening)
                    .foregroundStyle(dictation.listening ? Violet.inkSoft : Violet.ink)
                    .lineLimit(1...10)
                    .focused(focused)
                    .disabled((!state.canCompose && !acceptsDraftWhileStarting) || voice.on)
                    .opacity(voice.on ? 0 : 1)
                    // Return sends (or visibly explains why sending is blocked while preserving the draft);
                    // Cmd-Return queues it for when the agent is done; Shift-Return starts a new line.
                    .onKeyPress(.return, phases: .down) { press in
                        if press.modifiers.contains(.shift) || press.modifiers.contains(.option) {
                            draft.append("\n")
                        } else if press.modifiers.contains(.command) {
                            queue()
                        } else {
                            send()
                        }
                        return .handled
                    }
            }
            .padding(.horizontal, textInset - 12)
            .padding(.top, 8)
            .padding(.bottom, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            ZStack {
                if voice.on {
                    voiceKeys.transition(.resolve)
                } else {
                    keys.transition(.resolve)
                }
            }
            .animation(Violet.spring, value: voice.on)
        }
        // 12 all round: the round keys sit concentric in the composer's corners (16 + 12 = 28)
        .padding(12)
        // files dropped on the composer are added, as + does
        .dropDestination(for: URL.self) { urls, _ in
            let new = urls.filter { $0.isFileURL && !files.contains($0) }
            guard !new.isEmpty, state.canCompose else { return false }
            withAnimation(Violet.spring) { files.append(contentsOf: new) }
            return true
        } isTargeted: { over in withAnimation(Violet.hover) { dropping = over } }
        .overlay(RoundedRectangle(cornerRadius: Violet.composer, style: .continuous)
            .strokeBorder(Violet.ink.opacity(dropping ? 0.5 : 0), style: StrokeStyle(lineWidth: 1.5, dash: [5, 4])))
        // Esc stops dictation or voice chat
        .onExitCommand {
            if dictation.listening { withAnimation(Violet.spring) { dictation.stop() } }
            else if voice.on { voice.end() }
        }
        .background(RoundedRectangle(cornerRadius: Violet.composer, style: .continuous).fill(Violet.raised))
        .glass(radius: Violet.composer)
        .shadow(color: .black.opacity(Look.current == .liquid ? 0.04 : 0), radius: 4, y: 3)
        .shadow(color: .black.opacity(Look.current == .liquid ? 0.05 : 0), radius: 12)
        .contentShape(Rectangle())
        .onTapGesture { focused.wrappedValue = true }
        .animation(Violet.spring, value: files)
    }

    // MARK: the row of keys

    private var keys: some View {
        HStack(spacing: 8) {
            Menu {
                Button("Photos and files…", systemImage: "paperclip") { pickFiles() }
            } label: {
                Image(systemName: "plus").font(.system(size: 14, weight: .medium)).frame(width: 32, height: 32)
            }
            .menuStyle(.button)
            .buttonStyle(RoundKey(dark: false))
            .menuIndicator(.hidden)
            .fixedSize()
            .disabled(!state.canCompose || voice.on)
            .help("Add photos and files")
            .accessibilityIdentifier("composer.attach")
            Spacer(minLength: 8)
            ModelPill(models: state.models, choices: state.modelOptions, inChat: !state.items.isEmpty, pick: pickModel, add: addModel)
                .accessibilityIdentifier("composer.model_pill")
            if let thinking = state.thinking { ThinkingKey(thinking: thinking).transition(.opacity).accessibilityIdentifier("composer.thinking_pill") }
            Button(action: toggleDictation) {
                // dictating, the microphone becomes three bars that move with your voice
                if dictation.listening {
                    VoiceBars(level: dictation.level, live: true).transition(.opacity)
                } else {
                    Image(systemName: "mic").transition(.opacity)
                }
            }
            .buttonStyle(MicKey(on: dictation.listening))
            .disabled(!state.canCompose)
            .help(dictation.listening ? "Stop dictating" : "Dictate")
            .accessibilityLabel(dictation.listening ? "Stop dictating" : "Dictate")
            .accessibilityIdentifier("composer.dictate")
            // voice chat while the composer is empty; send as soon as there is something to send
            Button {
                if empty { voice.start() } else { send() }
            } label: {
                // voice chat wears the same five bars as dictation; send is an arrow
                if empty { VoiceBars().transition(.opacity) } else { Image(systemName: "arrow.up").transition(.opacity) }
            }
            .buttonStyle(ActionKey(tone: empty ? .live : .ink))
            .disabled(empty && (!state.canCompose || dictation.listening))
            .help(empty ? "Voice chat" : "Send (Return) · queue it for after (⌘Return)")
            .accessibilityLabel(empty ? "Voice chat" : "Send")
            .accessibilityIdentifier("composer.send")
            .accessibilityValue(empty ? "voice" : "send")
            .animation(Violet.spring, value: empty)
        }
    }

    /// voice chat's row: mute on the left and end on the right (what is happening is the line above)
    private var voiceKeys: some View {
        HStack(spacing: 8) {
            Button { voice.toggleMute() } label: {
                Image(systemName: voice.muted ? "mic.slash" : "mic").contentTransition(.symbolEffect(.replace))
            }
            // muted reads at a glance: the key turns red (as ChatGPT marks it)
            .buttonStyle(MuteKey(muted: voice.muted))
            .help(voice.muted ? "Unmute" : "Mute")
            Spacer()
            Button { voice.end() } label: {
                HStack(spacing: 6) { Image(systemName: "xmark").font(.system(size: 10, weight: .bold)); Text("End") }
            }
            .buttonStyle(Pill(kind: .dark, height: 32))
            .help("End voice chat")
        }
    }

    private var voiceLine: String {
        let said = voice.ears.text
        if !said.isEmpty && state.items.isEmpty { return said }
        switch voice.phase {
        case .listening: return voice.muted ? "Muted · unmute to talk" : (said.isEmpty ? "Talk to \(state.agentName)" : "Pause when you’re done")
        case .thinking: return "\(state.agentName) is thinking"
        case .speaking: return "Click to interrupt"
        case .off: return ""
        }
    }

    private func pickFiles() {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.prompt = "Add"
        guard panel.runModal() == .OK else { return }
        withAnimation(Violet.spring) { files.append(contentsOf: panel.urls.filter { !files.contains($0) }) }
    }
}

/// The key at the right end: orange for voice (the one solid colour, as ChatGPT gives its voice key one), ink to send.
struct ActionKey: ButtonStyle {
    enum Tone { case live, ink }
    let tone: Tone
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 14, weight: .semibold))
            .foregroundStyle(tone == .live ? Violet.onLive : Violet.onKey)
            .frame(width: 32, height: 32)
            .background(Violet.round.fill(tone == .live ? Violet.live : Violet.key))
            .contentShape(Violet.round)
            .scaleEffect(configuration.isPressed ? 0.92 : 1)
            .animation(Violet.press, value: configuration.isPressed)
            .animation(Violet.spring, value: tone == .live)
    }
}

/// The mute key in voice chat: quiet while it listens, red while muted.
struct MuteKey: ButtonStyle {
    let muted: Bool
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 14, weight: .medium))
            .foregroundStyle(muted ? Color.white : Violet.inkSoft)
            .frame(width: 32, height: 32)
            .background(Violet.round.fill(muted ? Color(red: 0.878, green: 0.18, blue: 0.165) : Violet.fill))
            .contentShape(Violet.round)
            .scaleEffect(configuration.isPressed ? 0.92 : 1)
            .animation(Violet.press, value: configuration.isPressed)
            .animation(Violet.spring, value: muted)
    }
}

/// The dictate key: quiet at rest; lit in the app's colour while it listens.
struct MicKey: ButtonStyle {
    let on: Bool
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 14, weight: .medium))
            .foregroundStyle(on ? Violet.onKey : Violet.inkSoft)
            .frame(width: 32, height: 32)
            .background(Violet.round.fill(on ? Violet.key : Violet.fill))
            .contentShape(Violet.round)
            .scaleEffect(configuration.isPressed ? 0.92 : 1)
            .animation(Violet.press, value: configuration.isPressed)
            .animation(Violet.spring, value: on)
    }
}

/// Who answers, in the composer's row: the provider first (Violet on this Mac, ChatGPT, Bro) and, under the chosen
/// one, its models. Quiet at rest (the name, its model softer, as ChatGPT sets it); a tile under the pointer.
struct ModelPill: View {
    /// the providers
    let models: [ModelChoice]
    /// the chosen provider's own models, when it has a choice of them (ChatGPT)
    var choices: ModelOptions? = nil
    /// the chat has messages: changing provider starts a new chat, so the menu asks first
    var inChat = false
    let pick: (String) -> Void
    var add: () -> Void = {}
    @State private var open = false
    /// the chosen provider's models show under it; a tap on it folds them away
    @State private var folded = false

    private var provider: ModelChoice? { models.first(where: \.selected) }

    var body: some View {
        Button { folded = false; open.toggle(); if open { choices?.opened() } } label: {
            HStack(spacing: 5) {
                let name = provider?.name ?? "Violet"
                if let model = choices?.keyLabel {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 5) {
                            Text(name)
                            Text(model).foregroundStyle(Violet.inkSoft)
                        }.fixedSize()
                        Text(ModelDecision.shortKey(name, model)).lineLimit(1).truncationMode(.tail)
                    }
                } else {
                    Text(name).lineLimit(1).fixedSize()
                }
                Image(systemName: "chevron.down").font(.system(size: 8.5, weight: .semibold)).foregroundStyle(Violet.inkSoft)
            }
        }
        .buttonStyle(ComposerQuietKey())
        .disabled(models.isEmpty)
        .help(([provider?.name, choices?.keyLabel].compactMap { $0 } + ["answers"]).joined(separator: " "))
        .popover(isPresented: $open, arrowEdge: .top) {
            ModelMenu(models: models, choices: choices, inChat: inChat, pick: pick, add: add, folded: $folded) { open = false }
        }
    }
}

/// The menu under the model key: the providers, the chosen one's models under it, and Add a model.
struct ModelMenu: View {
    let models: [ModelChoice]
    var choices: ModelOptions?
    var inChat = false
    let pick: (String) -> Void
    var add: () -> Void = {}
    @Binding var folded: Bool
    var close: () -> Void = {}
    /// the provider tapped while a chat is open: it waits for Switch, said under its row
    @State private var confirming: String?

    /// where a provider answers from, shown next to its name
    private static func place(of provider: String) -> String {
        switch provider {
        case "local": return ""
        case "codex", "chatgpt", "antigravity", "bro": return "cloud"
        default: return ""
        }
    }

    var body: some View {
            VStack(alignment: .leading, spacing: 2) {
                Text("Answered by").font(Violet.text(12).weight(.medium)).foregroundStyle(Violet.inkSoft)
                    .padding(.horizontal, 12).padding(.bottom, 6)
                ForEach(models) { m in
                    let hasModels = m.selected && choices != nil
                    Button {
                        if m.selected {
                            // A paired handset may still have its previous assistant: the choice is sent to it again,
                            // without leaving the current chat and without ever being refused.
                            pick(m.id)
                            if hasModels { withAnimation(Violet.spring) { folded.toggle() } } else { close() }
                        } else if inChat {
                            withAnimation(Violet.spring) { confirming = confirming == m.id ? nil : m.id }
                        } else {
                            pick(m.id)
                            close()
                        }
                    } label: {
                        MenuLine(name: m.name, line: m.line, on: m.selected, trail: m.unavailable ? "Unavailable" : Self.place(of: m.id))
                    }
                    .buttonStyle(MenuRow())
                    if confirming == m.id {
                        VStack(alignment: .leading, spacing: 10) {
                            let involvesBro = m.id == "bro" || models.contains { $0.id == "bro" && $0.selected }
                            Text(involvesBro ? "Bro has separate conversation history." : "Switch to \(m.name) for this conversation?")
                                .font(Violet.text(12.5)).foregroundStyle(Violet.inkSoft)
                                .fixedSize(horizontal: false, vertical: true)
                            HStack(spacing: 8) {
                                Button("Switch") {
                                    confirming = nil
                                    pick(m.id)
                                    close()
                                }
                                .buttonStyle(Pill(height: 30))
                                Button("Cancel") { withAnimation(Violet.spring) { confirming = nil } }
                                    .buttonStyle(ComposerQuietKey())
                            }
                        }
                        .padding(.horizontal, 12).padding(.bottom, 10)
                        .transition(.opacity.combined(with: .move(edge: .top)))
                    }
                    // the chosen provider's models, one step in, opened under it
                    if hasModels, !folded, let choices {
                        ModelRows(choices: choices, close: close)
                        .padding(.leading, 14)
                        .transition(.opacity.combined(with: .move(edge: .top)))
                    }
                }
                Rectangle().fill(Violet.line).frame(height: 1).padding(.vertical, 6).padding(.horizontal, 8)
                Button {
                    close()
                    add()
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: "plus").font(.system(size: 11, weight: .semibold))
                        Text("Add a model…")
                        Spacer()
                    }
                    .font(Violet.text(14))
                    .foregroundStyle(Violet.ink)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .contentShape(Rectangle())
                }
                .buttonStyle(MenuRow())
            }
            .padding(10)
            .frame(width: 300)
    }
}

/// The chosen provider's models, what there is to know about them, and when the list was checked.
private struct ModelRows: View {
    let choices: ModelOptions
    let close: () -> Void
    /// more than this many scroll
    private static let most = 6

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let heading = choices.heading { note(heading) }
            if choices.models.count > Self.most {
                ScrollView { rows }.frame(height: 290)
            } else { rows }
            ForEach(choices.notes, id: \.self) { note($0) }
            if choices.status != nil || choices.refresh != nil {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    if let status = choices.status {
                        Text(status).foregroundStyle(Violet.inkFaint).fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 0)
                    if let refresh = choices.refresh {
                        Button("Refresh models", action: refresh).buttonStyle(.plain).foregroundStyle(Violet.ink).fixedSize()
                            .accessibilityIdentifier("composer.refresh_models")
                    }
                }
                .font(Violet.text(11.5))
                .padding(.horizontal, 12).padding(.vertical, 6)
            }
        }
    }

    private var rows: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(choices.models) { c in
                Button {
                    choices.pick(c.id)
                    close()
                } label: {
                    MenuLine(name: c.name, line: c.line, on: c.selected, small: true, trail: c.unavailable ? "Unavailable" : "")
                        .opacity(c.unavailable ? 0.6 : 1)
                }
                .buttonStyle(MenuRow())
            }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(Violet.text(11.5)).foregroundStyle(Violet.inkSoft)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 12).padding(.vertical, 4)
    }
}

/// How hard it thinks, as its own key in the composer's row: a gauge whose needle shows the level, and a menu of
/// the levels, each with what it means.
struct ThinkingKey: View {
    let thinking: ThinkingChoice
    @State private var open = false

    /// the needle rises with the level; a level the model does not offer has no place on the gauge
    private var symbol: String {
        guard let step = thinking.needle else { return "exclamationmark.circle" }
        return "gauge.with.dots.needle." + ["0percent", "33percent", "50percent", "67percent", "100percent"][step]
    }
    private var name: String {
        guard let level = thinking.current else { return "Not set" }
        return level.unavailable ? "\(level.name), unavailable" : level.name
    }

    var body: some View {
        Button { open.toggle() } label: {
            Image(systemName: symbol).contentTransition(.symbolEffect(.replace))
        }
        .buttonStyle(RoundKey(dark: false))
        .help("Thinking: \(name)")
        .accessibilityLabel("Thinking, \(name)")
        .popover(isPresented: $open, arrowEdge: .top) {
            ThinkingMenu(thinking: thinking) { open = false }
        }
    }
}

/// The menu under the thinking key: the levels, each with what it means.
struct ThinkingMenu: View {
    let thinking: ThinkingChoice
    var close: () -> Void = {}

    var body: some View {
            VStack(alignment: .leading, spacing: 2) {
                Text("Thinking").font(Violet.text(12).weight(.medium)).foregroundStyle(Violet.inkSoft)
                    .padding(.horizontal, 12).padding(.bottom, 6)
                ForEach(thinking.levels) { level in
                    Button {
                        thinking.pick(level.id)
                        close()
                    } label: {
                        MenuLine(name: level.name, line: level.line, on: level.id == thinking.selected,
                                 trail: level.unavailable ? "Unavailable" : "")
                            .opacity(level.unavailable ? 0.6 : 1)
                    }
                    .buttonStyle(MenuRow())
                }
                Text("More thinking gives better answers to hard questions, and takes longer.")
                    .font(Violet.text(11.5)).foregroundStyle(Violet.inkFaint)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 12).padding(.top, 8)
            }
            .padding(10)
            .frame(width: 290)
    }
}

/// One line of a menu: a name, a softer line under it, and a tick when it is the one chosen.
private struct MenuLine: View {
    let name: String
    let line: String
    let on: Bool
    var small = false
    /// a quiet word beside the name (a provider's "local" or "cloud")
    var trail = ""

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                // the word shares the name's line, so the line under it keeps the row's whole width
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(name).font(Violet.text(small ? 13.5 : 14)).foregroundStyle(Violet.ink)
                    if !trail.isEmpty {
                        Text(trail).font(Violet.text(12)).foregroundStyle(Violet.inkSoft)
                            .lineLimit(1).fixedSize()
                    }
                }
                if !line.isEmpty {
                    Text(line).font(Violet.text(small ? 11.5 : 12)).foregroundStyle(Violet.inkSoft)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.trailing, 8)
            Image(systemName: "checkmark").font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Violet.ink).opacity(on ? 1 : 0).padding(.top, small ? 1 : 3)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, small ? 6 : 9)
        .contentShape(Rectangle())
    }
}

/// A key of words with no tile at rest: a quiet label in the composer's row, the grey tile only under the pointer.
struct ComposerQuietKey: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { QuietBody(configuration: configuration) }
    private struct QuietBody: View {
        let configuration: Configuration
        @State private var hover = false
        @Environment(\.isEnabled) private var enabled
        var body: some View {
            configuration.label
                .font(Violet.text(13.5))
                .foregroundStyle(Violet.ink)
                .padding(.horizontal, 11)
                .frame(height: 32)
                .background {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(hover || configuration.isPressed ? Violet.fill : .clear)
                        .animation(Violet.hover, value: hover)
                }
                .contentShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                .scaleEffect(configuration.isPressed ? 0.985 : 1)
                .animation(Violet.press, value: configuration.isPressed)
                .opacity(enabled ? 1 : 0.4)
                .geometryGroup()
                .onHover { hover = $0 }
        }
    }
}

private struct FileChip: View {
    let url: URL
    let remove: () -> Void
    var body: some View {
        HStack(spacing: 6) {
            Image(nsImage: NSWorkspace.shared.icon(forFile: url.path)).resizable().frame(width: 16, height: 16)
            Text(url.lastPathComponent).lineLimit(1)
            Button(action: remove) { Image(systemName: "xmark").font(.system(size: 8, weight: .bold)) }
                .buttonStyle(.plain)
                .foregroundStyle(Violet.inkSoft)
        }
        .font(Violet.text(12.5))
        .padding(.horizontal, 10)
        .frame(height: 28)
        .background(Violet.pill.fill(Violet.fill))
    }
}


/// Five bars, the one voice mark of the app: on the voice chat key at rest (a small waveform), and on the dictate key
/// while you dictate, where they follow your voice, the middle most, each with a little life of its own.
struct VoiceBars: View {
    var level: Double = 0
    var live = false
    @Environment(\.accessibilityReduceMotion) private var still
    private static let shape: [Double] = [0.38, 0.7, 1, 0.7, 0.38]

    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 30, paused: still || !live)) { t in
            let time = t.date.timeIntervalSinceReferenceDate
            HStack(spacing: 2) {
                ForEach(0..<5, id: \.self) { i in
                    let rest = Self.shape[i]
                    let wobble = (still || !live) ? 0 : 0.22 * (sin(time * (6.5 + Double(i) * 1.9) + Double(i) * 1.3) + 1) / 2
                    let reach = live ? min(1, 0.22 + level * 1.5 * rest + wobble * (0.4 + level)) : rest
                    Capsule().frame(width: 2.2, height: 3 + 11 * reach)
                }
            }
            .frame(height: 15)
            .animation(.easeOut(duration: 0.08), value: level)
        }
    }
}
