// The window: the agent of your phone, and one pill at the top that says which phone and how it is, and opens
// pairing. Nothing else for now.
import AppKit
import Combine
import SwiftUI

struct AgentWindow: View {
    @ObservedObject var host: HostModel
    @State private var drafts: [String: String] = [:]
    @State private var pairing = false
    @AppStorage("appearance") private var appearance: Appearance = .system
    @ObservedObject private var onboarding = AppDelegate.shared.onboarding
    @ObservedObject private var router = ShellRouter.shared

    /// The active conversation is scoped to this instance’s selected phone or emulator.
    private var phone: PairedPhone? { host.shownPhone }

    var body: some View {
        Group {
            if router.previewOnly && !onboarding.needed {
                PhonePanel(emulator: Emulator.shared, close: { router.showChat() },
                           pair: { router.showChat(); router.pending = .violetTab },
                           showChat: true)
                    .padding(.top, 40)
                    .background(Violet.side)
                    .background(WindowChrome())
            } else if onboarding.needed {
                // first run: which models to use, before anything else (never a phone)
                OnboardingView(onboarding: onboarding, chat: .shared, host: host)
            } else if let phone, let model = host.tenants[phone.key] {
                LiveConversation(model: model, discreet: phone.discreet, draft: Binding(
                    get: { drafts[phone.key, default: ""] },
                    set: { drafts[phone.key] = $0 }), pair: { pairing = true })
                    .id(phone.key)
                    .onAppear { model.start() }
            } else {
                // no phone's agent: ChatGPT answers from this Mac
                MacConversation(chat: .shared, pair: { pairing = true })
            }
        }
        .frame(minWidth: router.previewOnly && !onboarding.needed ? 340 : 760,
               maxWidth: router.previewOnly && !onboarding.needed ? 340 : .infinity, minHeight: 560)
        .ignoresSafeArea()
        .modifier(WhatsNewPresentation(controller: host.whatsNew, onboarding: onboarding.needed, pairing: pairing))
        .preferredColorScheme(appearance.scheme)
        .sheet(isPresented: $pairing) { PairSheet(host: host, close: { pairing = false }) }
        .onChange(of: host.physicalPhone?.key) { _, key in
            if key != nil { pairing = false }
        }
        .onChange(of: host.canPairPhysicalPhone) { wasAllowed, allowed in
            if wasAllowed && !allowed, host.physicalPhone != nil {
                pairing = false
            }
        }
        .onChange(of: host.pairingCompletion) { _, _ in pairing = false }
    }

    private static let noChats = ChatStore(preview: [])

    static var unpaired: ConversationState {
        var s = ConversationState()
        s.phoneName = ""
        s.canCompose = false
        s.composeHint = AppDelegate.shared.pairingKeysAvailable
            ? "Pair your Violet phone, and your agent starts here."
            : "This Mac can’t open its pairing keys. Choose Pair your phone to try again."
        return s
    }
}

/// A pill of glass: Liquid Glass where the system has it, a raised pill before it.
struct GlassPill: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        GlassPillBody(configuration: configuration)
    }
    private struct GlassPillBody: View {
        let configuration: Configuration
        var body: some View {
            let label = configuration.label
                .font(Violet.text(13))
                .foregroundStyle(Violet.ink)
                .lineLimit(1)
                .padding(.horizontal, 14)
                .frame(height: 30)
                .contentShape(Capsule())
                .scaleEffect(configuration.isPressed ? 0.97 : 1)
                .animation(Violet.press, value: configuration.isPressed)
            if #available(macOS 26.0, *) {
                label.background(Capsule().fill(Violet.raised.opacity(0.55)))
                    .glassEffect(.regular.interactive(), in: Capsule())
            } else {
                label.background(Capsule().fill(Violet.raised))
            }
        }
    }
}

/// A row in a menu: a fill fades in under the pointer.
struct MenuRow: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { MenuRowBody(configuration: configuration) }
    private struct MenuRowBody: View {
        let configuration: Configuration
        @State private var hover = false
        var body: some View {
            configuration.label
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(hover || configuration.isPressed ? Violet.fill : .clear)
                    .animation(Violet.hover, value: hover))
                .onHover { hover = $0 }
        }
    }
}

/// Light, dark, or as the Mac is.
struct AppearanceKey: View {
    @Binding var appearance: Appearance
    var body: some View {
        Button {
            withAnimation(Violet.spring) { appearance = appearance.next }
        } label: {
            Image(systemName: appearance.symbol)
                .contentTransition(.symbolEffect(.replace))
                .frame(width: 16)
        }
        .buttonStyle(GlassPill())
        .help("Appearance: \(appearance.name)")
        .accessibilityLabel("Appearance: \(appearance.name)")
    }
}

/// Your phone, on the Violet phone tab: how it is connected, what runs for it, pairing.
struct PhoneDetails: View {
    @ObservedObject var model: AgentModel
    let phone: PairedPhone
    let pair: () -> Void
    @ObservedObject private var host = AppDelegate.shared
    @State private var confirmingUnpair = false
    @State private var confirmingReplace = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            row("Connection", model.online ? (model.directPath == nil ? "Through the relay" : "Direct") : "Offline")
            if let arch = model.phoneArch { row("System", arch) }
            row("On this Mac", model.localModelsSummary.shortLabel)
            row("ChatGPT", model.codexSignIn == .signedIn ? "Signed in" : model.codexSignIn == .inBrowser ? "Signing in…" : "Not signed in")
            row("Google Antigravity", model.antigravitySignIn == .signedIn ? "Signed in" : model.antigravitySignIn == .inBrowser ? "Signing in…" : "Not signed in")
            if model.codexSignIn != .signedIn, let message = model.codexConnectionMessage {
                Text(message).font(Violet.text(12.5)).foregroundStyle(Violet.inkSoft)
            }
            HStack(spacing: 6) {
                if model.codexSignIn == .inBrowser {
                    Button("Cancel ChatGPT sign-in", action: model.cancelCodexSignIn).buttonStyle(Pill())
                } else if model.codexSignIn != .signedIn {
                    Button("Sign in to ChatGPT", action: model.signInToCodex).buttonStyle(Pill())
                        .accessibilityIdentifier("phone_details.signin_chatgpt")
                }
                if model.antigravitySignIn == .inBrowser {
                    Button("Cancel Antigravity sign-in", action: model.cancelAntigravitySignIn).buttonStyle(Pill())
                } else if model.antigravitySignIn != .signedIn {
                    Button("Sign in to Antigravity", action: model.signInToAntigravity).buttonStyle(Pill())
                        .accessibilityIdentifier("phone_details.signin_antigravity")
                }
            }
            .padding(.top, 4)
            if !phone.isEmulator {
                Divider().overlay(Violet.inkFaint.opacity(0.15))
                Text("One Violet is paired with this app.")
                    .font(Violet.text(12.5)).foregroundStyle(Violet.inkSoft)
                HStack(spacing: 8) {
                    Button("Replace phone") { confirmingReplace = true }
                        .buttonStyle(Pill())
                        .accessibilityIdentifier("phone_details.replace")
                    Button("Unpair") { confirmingUnpair = true }
                        .buttonStyle(Pill())
                        .accessibilityIdentifier("phone_details.unpair")
                }
            }
        }
        .padding(18)
        .frame(maxWidth: 440, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: Violet.card, style: .continuous).fill(Violet.raised))
        .padding(.top, 10)
        .alert("Unpair \(phone.displayName)?", isPresented: $confirmingUnpair) {
            Button("Cancel", role: .cancel) {}
            Button("Unpair", role: .destructive) { host.unpairPhysicalPhone() }
                .accessibilityIdentifier("phone_details.confirm_unpair")
        } message: {
            Text("This Mac will stop connecting to this phone. Your apps and data stay on the phone, and your chats and Preview edits stay on this Mac.")
        }
        .alert("Replace \(phone.displayName)?", isPresented: $confirmingReplace) {
            Button("Cancel", role: .cancel) {}
            Button("Pair new phone") {
                host.beginPhysicalPhoneReplacement()
                pair()
            }
            .accessibilityIdentifier("phone_details.confirm_replace")
        } message: {
            Text("Pair the Violet you want to use with this app. Your current phone stays paired until the new pairing succeeds. Apps, chats and Preview edits are kept.")
        }
    }

    private func row(_ name: String, _ value: String) -> some View {
        HStack { Text(name).foregroundStyle(Violet.inkSoft); Spacer(); Text(value) }.font(Violet.text(13.5))
    }
}

/// Old pairings stay available until the user explicitly chooses a phone for this app.
struct PhysicalPhoneSelection: View {
    @ObservedObject var host: HostModel
    let pair: () -> Void
    @State private var selected: PairedPhone?

    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            Text("Choose your Violet")
                .font(Violet.display(30)).foregroundStyle(Violet.ink)
                .accessibilityIdentifier("phone_selection.heading")
            Text("This app remembers more than one phone. Choose the one to connect and sync with Preview.")
                .font(Violet.text(14)).foregroundStyle(Violet.inkSoft)
                .fixedSize(horizontal: false, vertical: true)
            VStack(spacing: 0) {
                ForEach(host.physicalPhoneCandidates) { phone in
                    Button { selected = phone } label: {
                        HStack(spacing: 14) {
                            Image(systemName: "iphone").font(.system(size: 22))
                            VStack(alignment: .leading, spacing: 4) {
                                Text(phone.displayName).font(Violet.text(15))
                                if let date = phone.addedAt {
                                    Text("Paired \(date.formatted(date: .abbreviated, time: .shortened))")
                                        .font(Violet.text(12)).foregroundStyle(Violet.inkSoft)
                                }
                                Text("Pairing \(phone.key.suffix(6))")
                                    .font(Violet.text(11.5)).foregroundStyle(Violet.inkFaint)
                            }
                            Spacer(minLength: 12)
                            Image(systemName: "chevron.right").foregroundStyle(Violet.inkFaint)
                        }
                        .foregroundStyle(Violet.ink)
                        .padding(16)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("phone_selection.choose.\(phone.key)")
                    if phone.id != host.physicalPhoneCandidates.last?.id {
                        Divider().padding(.horizontal, 16)
                    }
                }
            }
            .background(RoundedRectangle(cornerRadius: Violet.card).fill(Violet.raised))
            Text("Other saved pairings will be disconnected from this app. Their apps, chats and files are kept.")
                .font(Violet.text(12.5)).foregroundStyle(Violet.inkSoft)
                .fixedSize(horizontal: false, vertical: true)
            Button("Pair this phone again") {
                host.beginPhysicalPhoneReplacement()
                pair()
            }
            .buttonStyle(Pill())
            .accessibilityIdentifier("phone_selection.pair_again")
        }
        .frame(maxWidth: 440, alignment: .leading)
        .frame(maxWidth: .infinity)
        .alert("Use \(selected?.displayName ?? "this Violet")?", isPresented: Binding(
            get: { selected != nil }, set: { if !$0 { selected = nil } }
        )) {
            Button("Cancel", role: .cancel) { selected = nil }
            if let phone = selected {
                Button("Use this phone") {
                    host.choosePhysicalPhone(phone.key)
                    selected = nil
                }
                .accessibilityIdentifier("phone_selection.confirm")
            }
        } message: {
            Text("Preview and Send to Violet will use this phone. The other saved phones will be disconnected from this app. Their apps, chats and files are kept.")
        }
    }
}

/// Pairing: the Mac shows a code, the phone scans it. If the relay can't be reached, it says so.
struct PairSheet: View {
    @ObservedObject var host: HostModel
    let close: () -> Void
    var preview: Bool = false

    var body: some View {
        VStack(spacing: 24) {
            if !host.pairingKeysAvailable || host.canPairPhysicalPhone || preview {
                PairingGuide(host: host, preview: preview, inSheet: true)
            } else {
                Text("Choose your Violet first")
                    .font(Violet.display(26)).foregroundStyle(Violet.ink)
                Text("Open Violet in the sidebar to choose a saved phone or replace the current pairing.")
                    .font(Violet.text(14)).foregroundStyle(Violet.inkSoft)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Button("Cancel", action: close)
                .buttonStyle(Pill()).keyboardShortcut(.cancelAction)
                .accessibilityIdentifier("pairing.cancel")
        }
        .padding(30)
        .frame(width: 440)
        .background(Violet.ground)
        .onDisappear {
            if !preview { host.cancelPhysicalPhoneReplacement() }
        }
    }
}

/// The two ways to pair Violet with this Mac.
struct PairingGuide: View {
    @ObservedObject var host: HostModel
    var preview = false

    // The sheet already owns Cancel. Inline scanning can return to the code.
    var inSheet = false

    private enum Mode: String, CaseIterable {
        case showCode = "Show QR code"
        case camera = "Use Mac camera"
    }

    @State private var mode = Mode.showCode

    var body: some View {
        VStack(spacing: 24) {
            Picker("Pairing mode", selection: $mode) {
                ForEach(Mode.allCases, id: \.self) { option in
                    Text(option.rawValue).tag(option)
                }
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .frame(width: 270)

            switch mode {
            case .showCode:
                PairingCode(host: host, preview: preview)
                Text("On your Violet, open Agent and choose Scan the Mac’s code. Or use the Mac camera to scan the code on your phone.")
                    .font(Violet.text(13.5)).foregroundStyle(Violet.inkSoft)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: 340)
            case .camera:
                ScannerView(host: host, onCancel: inSheet ? nil : { mode = .showCode })
            }
        }
        .frame(maxWidth: .infinity)
    }
}

private struct PairingCode: View {
    @ObservedObject var host: HostModel
    let preview: Bool
    @State private var shownAt = Date()
    @State private var now = Date()
    private let tick = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

    private var relayDown: Bool { !preview && host.pairingError == nil && !host.relayUp && now.timeIntervalSince(shownAt) > 12 }
    private var code: String? {
        return host.showingCode ?? (preview ? "violet-agent:preview" : nil)
    }

    var body: some View {
        VStack(spacing: 18) {
            Text("Scan this with your Violet")
                .font(Violet.display(34)).tracking(-0.34).foregroundStyle(Violet.ink)
            ZStack {
                RoundedRectangle(cornerRadius: 28, style: .continuous).fill(Color.white)
                if let code, let png = qrPNG(code), let image = NSImage(data: png) {
                    Image(nsImage: image).interpolation(.none).resizable().padding(22)
                        .accessibilityLabel("Pairing QR code")
                        .accessibilityIdentifier("pairing.qr_code")
                        .opacity((relayDown || host.pairingError != nil) ? 0.12 : 1)
                } else if host.pairingError != nil {
                    Image(systemName: "lock.fill").font(.system(size: 32)).foregroundStyle(Color.black)
                } else {
                    AgentRing(mode: .load, colour: .black).frame(width: 40, height: 40)
                }
            }
            .frame(width: 236, height: 236)
            .animation(.easeOut(duration: 0.25), value: code)

            if code != nil && !relayDown && host.pairingError == nil {
                Text("On your phone, open Agent and tap Scan the Mac’s code. The code works once.")
                    .font(Violet.text(13)).foregroundStyle(Violet.inkSoft)
                    .multilineTextAlignment(.center).frame(maxWidth: 320)
            }

            if let error = host.pairingError {
                Text(error).font(Violet.text(13)).foregroundStyle(Violet.ink)
                    .multilineTextAlignment(.center).frame(maxWidth: 320)
                    .accessibilityIdentifier("pairing.error")
            } else if relayDown {
                Text("This Mac can’t reach the relay. Check its internet connection and try again.")
                    .font(Violet.text(13)).foregroundStyle(Violet.ink).multilineTextAlignment(.center)
                    .frame(maxWidth: 320)
            }
            if relayDown || host.pairingError != nil {
                Button("Try again") { host.cancelCode(); shownAt = Date(); now = Date(); host.showCode(allowInteraction: true) }
                    .accessibilityIdentifier("pairing.retry")
                    .buttonStyle(Pill(kind: .dark))
            }
        }
        .onAppear { if !preview { shownAt = Date(); if host.showingCode == nil { host.showCode() } } }
        .onDisappear { if !preview { host.cancelCode() } }
        .onReceive(tick) { now = $0 }
    }
}
