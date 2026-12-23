// Violet Agent for macOS: pairs with the VioletOS phone by its QR code and
// runs the local voice server (VoiceAgent.swift), which hears the phone, talks,
// and has the apps asked for built and installed. See companion/mac/README.md.
// The window is the agent alone (AgentWindow.swift); --preview shows it with made-up data (Preview.swift).
import SwiftUI

/// Starts the agent when the app launches, whether or not a window appears
/// (macOS may not show one, for example while another copy is running).
final class AppDelegate: NSObject, NSApplicationDelegate {
    static let shared = HostModel()
    func applicationWillTerminate(_ notification: Notification) {
        EmulatorControlServer.shared.stop()
        VioletGlassDaemon.shared.stop()
        AppUpdater.shared.stop()
        Emulator.shared.stopForTermination()
        AppDelegate.shared.stop()
    }

    func applicationWillFinishLaunching(_ notification: Notification) {
        Violet.registerFonts()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        if let i = CommandLine.arguments.firstIndex(of: "--ring-frames"), i + 1 < CommandLine.arguments.count {
            RingFrames.write(to: URL(fileURLWithPath: CommandLine.arguments[i + 1]))
            exit(0)
        }
        // `--app-icon DIR`: writes the ring icon and quits
        if let i = CommandLine.arguments.firstIndex(of: "--app-icon"), i + 1 < CommandLine.arguments.count {
            RingIcon.write(to: URL(fileURLWithPath: CommandLine.arguments[i + 1]))
            exit(0)
        }
        AppDelegate.shared.start()
        if PreviewScreen.requested == nil && Snapshot.directory == nil {
            if !AgentIsolation.isIsolated {
                AppUpdater.shared.start()
            }
            VioletGlassDaemon.shared.start()
            AppDelegate.shared.startEmulatorControlServer()
        }
        // Early async prewarm on normal launch (or explicit `--emulator`) so QEMU starts booting
        // in parallel with window creation and the drawer glide, with zero main-thread blocking.
        let normalLaunch = PreviewScreen.requested == nil
            && Snapshot.directory == nil
            && !AppDelegate.shared.onboarding.needed
            && !AppDelegate.shared.onboarding.fixture.fresh
        if CommandLine.arguments.contains("--emulator") || OnboardingLaunch.previewOnly(CommandLine.arguments) || normalLaunch {
            Emulator.shared.start()
        }
        // `--write-app "Title|what it is"`: the Mac writes that app at once (to check the writer without the window)
        let args = CommandLine.arguments
        if let i = args.firstIndex(of: "--write-app"), i + 1 < args.count {
            let parts = args[i + 1].split(separator: "|", maxSplits: 1).map(String.init)
            MacChat.shared.build(title: parts[0], brief: parts.count > 1 ? parts[1] : parts[0])
        }
        Snapshot.runIfAsked {
            if let screen = PreviewScreen.requested { AnyView(PreviewRoot(host: AppDelegate.shared, first: screen)) }
            else { AnyView(AgentWindow(host: AppDelegate.shared)) }
        }
        Snapshot.openPreviewIfNeeded {
            PreviewRoot(host: AppDelegate.shared, first: PreviewScreen.requested ?? .working)
        }
    }
}

@main
struct VioletAgentApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @ObservedObject private var router = ShellRouter.shared
    private var compact: Bool { router.previewOnly && !AppDelegate.shared.onboarding.needed && PreviewScreen.requested == nil }
    var body: some Scene {
        Window("Violet", id: "host") {
            if let screen = PreviewScreen.requested {
                PreviewRoot(host: AppDelegate.shared, first: screen)
            } else {
                AgentWindow(host: AppDelegate.shared)
            }
        }
        .defaultAppStorage(AgentIsolation.defaults)
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: compact ? 340 : 980, height: 760)
        .windowResizability(compact ? .contentSize : .contentMinSize)
        Settings {
            HostPrivacySettings()
                .defaultAppStorage(AgentIsolation.defaults)
        }
    }
}

/// Locomo Music's controls, for when plugins come back to the window.
struct LocomoView: View {
    @EnvironmentObject var model: AgentModel
    @StateObject private var usbSync = LocomoUsbSync()
    let remove: () -> Void

    var body: some View {
        Form {
            Section("Locomo Music") {
                Text(model.locomoStatus)
                Button("Enable One-Tap Generation…") { LocomoSetup.requestAccessibility() }
                Button("Remove Plugin", action: remove)
                    .disabled(model.locomoRunning)
            }
            Section("Sync over USB") {
                HStack {
                    if usbSync.devices.isEmpty {
                        Label("No Violet phone on USB", systemImage: "cable.connector.slash")
                            .foregroundStyle(.secondary)
                    } else if usbSync.devices.count == 1, let dev = usbSync.devices.first {
                        Label(dev.label, systemImage: "cable.connector")
                    } else {
                        Picker("Phone", selection: $usbSync.selectedDeviceID) {
                            ForEach(usbSync.devices) { dev in
                                Text(dev.label).tag(dev.id)
                            }
                        }
                    }
                    Spacer()
                    Button("Refresh") { usbSync.refreshDevices() }
                        .disabled(usbSync.syncing || usbSync.scanning)
                }
                HStack {
                    Button("Sync Favorites") { usbSync.startSync(all: false) }
                        .buttonStyle(.borderedProminent)
                        .disabled(usbSync.syncing || usbSync.devices.isEmpty)
                    Button("Sync All") { usbSync.startSync(all: true) }
                        .disabled(usbSync.syncing || usbSync.devices.isEmpty)
                    if usbSync.syncing {
                        Button("Stop") { usbSync.cancel() }
                    }
                }
                if usbSync.syncing {
                    if let fraction = usbSync.progress {
                        ProgressView(value: fraction)
                    } else {
                        ProgressView().controlSize(.small)
                    }
                }
                Text(usbSync.error ?? usbSync.status)
                    .font(.callout)
                    .foregroundStyle(usbSync.error == nil ? Color.secondary : Color.red)
            }
        }
        .formStyle(.grouped)
        .onAppear { usbSync.refreshDevices() }
    }
}
