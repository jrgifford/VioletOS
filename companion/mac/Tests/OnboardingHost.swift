// Host test for first-run setup's rules (VioletAgent/Onboarding.swift): who sees it, what this Mac can run, what the
// choice screen offers, what the sidebar says about the local models, and a newly paired phone's one new chat.
// Run by `make test-unit` on a Mac.
import Foundation
import CoreGraphics

var failures = 0
func check(_ ok: @autoclosure () -> Bool, _ what: String, line: Int = #line) {
    if !ok() { failures += 1; print("FAIL (line \(line)): \(what)") }
}

@main
struct OnboardingHost {
    static let gb: UInt64 = 1 << 30

    static func snapshot(_ mode: ModelInstallFixtureMode) -> ModelInstallSnapshot {
        let installed: Set<ModelInstallUnit>
        switch mode {
        case .ready, .stopped: installed = [.inkling, .speechStack]
        case .failed, .resumable, .cancelled: installed = [.speechStack]
        case .idle, .downloading: installed = []
        }
        let coordinator = ModelInstallCoordinator(executor: FixtureModelInstallExecutor(installedUnits: installed))
        coordinator.applyFixture(mode)
        return coordinator.snapshot
    }

    static func main() throws {
        // who sees setup
        let nobody = ExistingSignals()
        var done = OnboardingRecord(); done.done = true
        check(OnboardingLaunch.decide(record: nil, signals: nobody, arguments: [], fresh: false) == .show, "a new Mac sees setup")
        check(OnboardingLaunch.decide(record: OnboardingRecord(), signals: nobody, arguments: [], fresh: false) == .show, "a relaunch before choosing sees it again")
        check(OnboardingLaunch.decide(record: OnboardingRecord(), signals: ExistingSignals(chatGPTSignedIn: true), arguments: [], fresh: false) == .show,
              "signing in and quitting before setup ends still shows it")
        check(OnboardingLaunch.decide(record: done, signals: nobody, arguments: [], fresh: false) == .skip, "set up once, never again")
        check(OnboardingLaunch.decide(record: nil, signals: ExistingSignals(savedPhones: 1), arguments: [], fresh: false) == .migrate, "a saved pairing is an existing user")
        check(OnboardingLaunch.decide(record: nil, signals: ExistingSignals(macChat: true), arguments: [], fresh: false) == .migrate, "an earlier chat is an existing user")
        check(OnboardingLaunch.decide(record: nil, signals: ExistingSignals(chatGPTSignedIn: true), arguments: [], fresh: false) == .migrate, "a ChatGPT sign-in is an existing user")
        check(OnboardingLaunch.decide(record: nil, signals: nobody, arguments: ["app", "--preview", "home"], fresh: false) == .skip, "previews skip setup")
        check(OnboardingLaunch.decide(record: nil, signals: nobody, arguments: ["app", "--preview-only"], fresh: false) == .skip, "live Preview-only launch skips setup")
        check(OnboardingLaunch.previewOnly(["app", "--preview-only"]), "Preview-only requests the compact layout")
        check(!OnboardingLaunch.previewOnly(["app", "--emulator"]), "ordinary emulator launches retain their layout")
        let visible = CGRect(x: 0, y: 0, width: 1512, height: 900)
        let compact = CGRect(x: 893, y: 100, width: 340, height: 760)
        let restored = OnboardingLaunch.restoredPreviewFrame(compact: compact, previous: nil, visible: visible)
        check(restored.width == 1100 && visible.contains(restored), "direct launch restores usable chat within display")
        let normal = CGRect(x: 80, y: 40, width: 1200, height: 800)
        check(OnboardingLaunch.restoredPreviewFrame(compact: compact, previous: normal, visible: visible) == normal,
              "compact toggle remembers regular window")
        let smallDisplay = CGRect(x: 0, y: 0, width: 800, height: 600)
        check(smallDisplay.contains(OnboardingLaunch.restoredPreviewFrame(compact: compact, previous: normal, visible: smallDisplay)),
              "restoration stays on the current display")
        check(OnboardingLaunch.decide(record: done, signals: ExistingSignals(savedPhones: 2), arguments: [], fresh: true) == .show, "the fixture shows it whatever is on disk")
        check(OnboardingRecord.existingUser.path == nil && OnboardingRecord.existingUser.done, "an existing user has nothing chosen and nothing gated")

        // the record survives a round trip, and an unknown path reads as none
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("violet-onboarding-\(UUID().uuidString)")
        let store = OnboardingStore(file: folder.appendingPathComponent("onboarding.json"))
        var kept = OnboardingRecord(); kept.done = true; kept.path = .both; kept.pendingChat = "abc"; kept.greeted = ["abc"]
        store.save(kept)
        check(store.load() == kept, "the record is kept between launches")
        try? Data(#"{"done":true,"path":"something-new"}"#.utf8).write(to: store.file!)
        check(store.load()?.done == true && store.load()?.path == nil, "an unknown choice reads as no choice")
        check(OnboardingStore(file: nil).load() == nil, "a fixture's store keeps nothing")
        try? FileManager.default.removeItem(at: folder)

        // what this Mac can run
        check(LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: 400_000_000_000)) == .supported, "a large Mac is supported")
        check(LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 32 * gb, freeBytes: nil)) == .supported, "32 GB is enough; unknown space does not block")
        check(LocalSupport.check(MacFacts(appleSilicon: false, memoryBytes: 64 * gb)) == .needsAppleSilicon, "Intel is not supported")
        check(LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 16 * gb)) == .needsMemory(haveGB: 16), "16 GB is too little")
        check(LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: 9_000_000_000)) == .needsSpace(freeGB: 9), "9 GB free is too little")
        check(LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: 9_000_000_000, localInstalled: true)) == .supported,
              "models already here need no more room")
        check(LocalSupport.spaceGB == 24 && LocalSupport.downloadSize == "21.3 GB", "fresh install includes current speech models and reserve")
        for free in [19_000_000_000, 23_999_999_999] as [Int64] {
            check(!LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: free)).canInstall,
                  "actual free bytes below 24 decimal GB must block a fresh install")
        }
        check(LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: 24_000_000_000)).canInstall,
              "24 decimal GB admits a fresh install")
        check(LocalSupport.check(MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: 0, localInstalled: true)).canInstall,
              "existing model paths and retries stay usable on a full disk")
        // Compare the live onboarding measurement with the installer's actual convention.
        let diskProbe = Process()
        let diskOutput = Pipe()
        diskProbe.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        diskProbe.arguments = ["-c", "import shutil,sys;print(shutil.disk_usage(sys.argv[1]).free)", NSHomeDirectory()]
        diskProbe.standardOutput = diskOutput
        try diskProbe.run()
        let output = diskOutput.fileHandleForReading.readDataToEndOfFile()
        diskProbe.waitUntilExit()
        let pythonFree = Int64(String(decoding: output, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines))
        let live = MacFacts.live(installed: false, volume: FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("missing-\(UUID())/models"))
        check(diskProbe.terminationStatus == 0 && pythonFree != nil && live.freeBytes != nil, "actual disk probe succeeds")
        if let pythonFree, let actualFree = live.freeBytes {
            check(abs(actualFree - pythonFree) < 256 * 1_024 * 1_024,
                  "live onboarding uses actual free bytes, excluding purgeable capacity (allow concurrent writes)")
        }
        check(LocalSupport.needsMemory(haveGB: 16).limitation?.contains("16 GB") == true, "the limit names what this Mac has")
        check(LocalSupport.supported.limitation == nil, "a supported Mac has nothing to explain")
        check(MacFacts.fixture(["VIOLET_MAC_FIXTURE": "memory16"]).map(LocalSupport.check) == .needsMemory(haveGB: 16), "the unsupported-Mac fixture")
        check(MacFacts.fixture([:]) == nil, "no fixture, the real Mac")

        // the choice screen
        check(OnboardingScreen.resolve(nil, support: .supported, chatGPT: .signedOut) == .both, "Both is offered first")
        check(OnboardingScreen.resolve(nil, support: .needsMemory(haveGB: 16), chatGPT: .signedOut) == .chatGPT, "an unsupported Mac starts on ChatGPT")
        check(OnboardingScreen.resolve(.local, support: .needsMemory(haveGB: 16), chatGPT: .signedOut) == .chatGPT, "a choice this Mac cannot have gives way")
        check(OnboardingScreen.resolve(nil, support: .supported, chatGPT: .unavailable) == .local, "no Codex, local only")
        check(OnboardingScreen.resolve(nil, support: .needsAppleSilicon, chatGPT: .unavailable) == nil, "nothing to choose from")
        check(OnboardingScreen.resolve(.local, support: .supported, chatGPT: .waiting) == .local, "the choice stands while signing in")
        var screen = OnboardingScreen(support: .needsMemory(haveGB: 16), chatGPT: .signedOut, pick: .chatGPT)
        check(!screen.enabled(.local) && !screen.enabled(.both) && screen.enabled(.chatGPT), "unsupported: ChatGPT is the path")
        check(screen.primary == .connect && screen.offersLater && screen.message?.problem == false, "unsupported: connect, or later, with the reason")
        screen = OnboardingScreen(support: .supported, chatGPT: .signedOut, pick: .local)
        check(screen.primary == .go && !screen.offersLater && screen.message == nil, "local needs no account and says nothing more")
        screen.pick = .both
        check(screen.primary == .connect, "Both connects ChatGPT first")
        screen.chatGPT = .waiting
        check(screen.primary == .cancel && screen.message?.busy == true && !screen.enabled(.local) && !screen.offersLater, "signing in: only cancel")
        screen.chatGPT = .didNotFinish
        check(screen.primary == .connect && screen.message?.problem == true && screen.offersLater && screen.enabled(.local), "a failed sign-in can be retried, changed or left")
        screen.chatGPT = .signedIn("me@example.com")
        check(screen.primary == .go && screen.line(for: .chatGPT).contains("me@example.com") && !screen.offersLater, "signed in: continue")
        check(ModelPath.both.wantsLocal && ModelPath.both.wantsChatGPT && !ModelPath.local.wantsChatGPT && !ModelPath.chatGPT.wantsLocal, "what each choice wants")
        var agyScreen = OnboardingScreen(support: .supported, chatGPT: .unavailable, antigravity: .signedOut, cloudProvider: .antigravity, pick: .both)
        check(agyScreen.available(.both) && agyScreen.available(.chatGPT), "Cloud and Both work when only Antigravity is available")
        check(agyScreen.primary == .connect && agyScreen.primaryTitle == "Connect Google Antigravity", "Both + Antigravity connects Antigravity")
        check(agyScreen.line(for: .both).contains("Google Antigravity"), "Both subtitle names selected cloud provider")
        agyScreen.antigravity = .signedIn("you@gmail.com")
        check(agyScreen.primary == .go && agyScreen.line(for: .chatGPT).contains("you@gmail.com"), "Antigravity signed in continues")
        check(OnboardingScreen.resolveCloud(.codex, chatGPT: .unavailable, antigravity: .signedOut) == .antigravity, "falls back to available cloud provider")
        let installScreen = OnboardingScreen(support: .supported, chatGPT: .signedOut, antigravity: .unavailable, cloudProvider: .antigravity, pick: .both)
        check(installScreen.primary == .install && installScreen.primaryTitle == "Install Antigravity CLI" && installScreen.offersLater,
              "offers Install Antigravity CLI when agy is not yet installed")
        check(installScreen.message?.text.contains("agy") == true && installScreen.message?.text.contains("desktop app") == true,
              "install message makes clear the separate agy CLI is required")

        // passive cloud discovery must never override an explicit Local choice or silently switch providers
        var localOnlyRecord = OnboardingRecord(); localOnlyRecord.done = true; localOnlyRecord.path = .local
        var bothRecord = OnboardingRecord(); bothRecord.done = true; bothRecord.path = .both
        check(!CloudDiscoveryPolicy.shouldLeaveLocalMode(record: localOnlyRecord, explicitUserAction: false),
              "passive discovery preserves explicit Local mode")
        check(CloudDiscoveryPolicy.shouldLeaveLocalMode(record: localOnlyRecord, explicitUserAction: true),
              "explicit connect leaves Local mode")
        check(!CloudDiscoveryPolicy.shouldAutoSelectProvider(explicitUserAction: false, codexConnected: false, savedDefault: nil),
              "passive discovery never mutates default cloud provider")
        check(CloudDiscoveryPolicy.shouldAutoSelectProvider(explicitUserAction: true, codexConnected: false, savedDefault: nil),
              "explicit connect auto-selects when no other cloud provider is connected or saved")
        check(!CloudDiscoveryPolicy.shouldAutoSelectProvider(explicitUserAction: true, codexConnected: true, savedDefault: nil),
              "explicit connect keeps existing default when ChatGPT is already connected")
        check(!CloudDiscoveryPolicy.shouldActivateCloud(record: localOnlyRecord, onboardingNeeded: false),
              "passive discovery never activates cloud while Local-only mode is selected")
        check(!CloudDiscoveryPolicy.shouldActivateCloud(record: bothRecord, onboardingNeeded: true),
              "passive discovery waits until onboarding finishes")
        check(CloudDiscoveryPolicy.shouldActivateCloud(record: bothRecord, onboardingNeeded: false),
              "cloud activates after user selects Both or Cloud")
        check(CloudDiscoveryPolicy.shouldActivateCloud(record: .existingUser, onboardingNeeded: false),
              "cloud activates for existing users without a Local-only restriction")

        // the sidebar's word
        var local = OnboardingRecord(); local.done = true; local.path = .local
        var cloud = local; cloud.path = .chatGPT
        let legacy = OnboardingRecord.existingUser
        func badge(_ mode: ModelInstallFixtureMode, _ record: OnboardingRecord, phone: Bool = false, running: Bool = false) -> LocalModelsBadge {
            .from(snapshot: snapshot(mode), record: record, hasPhone: phone, localChatRunning: running)
        }
        if case .working(let percent, _) = badge(.downloading, local) {
            check(percent != nil && percent! > 0 && percent! < 100, "downloading shows how far in all")
        } else { check(false, "downloading shows progress") }
        if case .working = badge(.downloading, legacy) {} else { check(false, "a download shows for an existing user too") }
        check(badge(.failed, local) == .failed && badge(.failed, legacy) == .failed, "a failed download needs the user, whoever they are")
        check(badge(.cancelled, local) == .paused, "a cancelled download is paused")
        check(badge(.idle, local) == .paused, "chosen but not arriving reads as paused")
        check(badge(.idle, legacy) == .hidden && badge(.idle, cloud) == .hidden, "nothing chosen locally, nothing shown")
        check(badge(.ready, legacy) == .hidden, "an existing user is told nothing new")
        check(badge(.ready, local) == .installed, "installed with no phone is not yet chat")
        check(badge(.ready, local, phone: true, running: true) == .ready, "ready when the local chat runs for a phone")
        var seen = local; seen.acknowledged = 1
        check(badge(.ready, seen) == .hidden && badge(.ready, seen, phone: true, running: true) == .ready, "installed is said once; ready still to come")
        seen.acknowledged = 2
        check(badge(.ready, seen, phone: true, running: true) == .hidden, "ready is said once")
        check(LocalModelsBadge.ready.title == "Local chat is ready" && LocalModelsBadge.failed.trailing == "Needs you", "the words")
        check(LocalModelsBadge.overall(snapshot(.idle)) == nil, "nothing to measure before it starts")
        check(LocalModelsBadge.overall(snapshot(.ready)) == 1, "all here is all of it")
        if let part = LocalModelsBadge.overall(snapshot(.resumable)) {
            check(abs(part - 3.9 / (17.335 + 3.9)) < 0.001, "the voice models alone are their share of the whole")
        } else { check(false, "the voice models alone are measured") }

        // taking the download up again at launch
        check(LocalWait.resumes(record: local, snapshot: snapshot(.idle), support: .supported, fixture: false), "a launch carries the download on")
        check(!LocalWait.resumes(record: local, snapshot: snapshot(.idle), support: .supported, fixture: true), "never under a fixture")
        check(!LocalWait.resumes(record: cloud, snapshot: snapshot(.idle), support: .supported, fixture: false), "not when ChatGPT alone was chosen")
        check(!LocalWait.resumes(record: legacy, snapshot: snapshot(.idle), support: .supported, fixture: false), "not for an existing user")
        var paused = local; paused.localPaused = true
        check(!LocalWait.resumes(record: paused, snapshot: snapshot(.idle), support: .supported, fixture: false), "not after the user stopped it")
        check(!LocalWait.resumes(record: local, snapshot: snapshot(.ready), support: .supported, fixture: false), "not when all is here")
        check(LocalWait.resumes(record: local, snapshot: snapshot(.resumable), support: .needsSpace(freeGB: 18), fixture: false),
              "little room left by a partial download does not stop it being taken up")
        check(!LocalWait.resumes(record: local, snapshot: snapshot(.idle), support: .needsMemory(haveGB: 16), fixture: false), "not on a Mac that cannot run them")
        check(LocalWait.waiting(snapshot(.downloading)).hint == LocalWait.downloading, "downloading says so")
        check(LocalWait.waiting(snapshot(.failed)).hint == LocalWait.stopped, "a failed download is not said to be downloading")
        check(LocalWait.waiting(snapshot(.cancelled)).hint == LocalWait.paused && LocalWait.waiting(snapshot(.idle)).hint == LocalWait.paused, "nor a paused one")
        var later = OnboardingScreen(support: .supported, chatGPT: .didNotFinish, pick: .both)
        check(later.offersLater && later.laterPath == .chatGPT, "set up later never starts the download by itself")
        later.pick = .local
        check(!later.offersLater, "Continue is already the way in for Local")
        later = OnboardingScreen(support: .supported, chatGPT: .unknown, pick: .both)
        check(!later.primaryEnabled, "no connecting before it is known whether ChatGPT is signed in")
        later.pick = .local
        check(later.primaryEnabled, "Local can continue at once")
        var voices = snapshot(.downloading)
        voices.activeUnit = .speechStack
        voices.localVoiceGroup.progress = ModelInstallProgress(downloadedBytes: 50, totalBytes: 100, completedItems: 2, totalItems: 5)
        if let part = LocalModelsBadge.overall(voices) { check(abs(part - 3.9 * 0.5 / (17.335 + 3.9)) < 0.001, "the voice models count the ones done, not one file") }
        else { check(false, "the voice models are measured as they arrive") }

        // a newly paired phone's one new chat
        check(NewChatRule.owes(known: [], greeted: [], incoming: "a", emulator: false), "a new phone is owed a chat")
        check(!NewChatRule.owes(known: ["a"], greeted: [], incoming: "a", emulator: false), "a saved pairing paired again is not")
        check(!NewChatRule.owes(known: [], greeted: ["a"], incoming: "a", emulator: false), "nor one forgotten and paired again")
        check(!NewChatRule.owes(known: [], greeted: [], incoming: "a", emulator: true), "nor the emulator")
        check(NewChatRule.step(pending: nil, shown: "a", chatReady: true, busy: false, spot: .violetTab) == .nothing, "nothing owed, nothing done")
        check(NewChatRule.step(pending: "a", shown: "b", chatReady: true, busy: false, spot: .violetTab) == .nothing, "another phone's conversation is left alone")
        check(NewChatRule.step(pending: "a", shown: "a", chatReady: false, busy: false, spot: .violetTab) == .wait, "it waits for the chat to be ready")
        check(NewChatRule.step(pending: "a", shown: "a", chatReady: true, busy: true, spot: .violetTab) == .wait, "and for the agent to finish")
        check(NewChatRule.step(pending: "a", shown: "a", chatReady: true, busy: false, spot: .violetTab) == .create(open: true), "then it opens")
        check(NewChatRule.step(pending: "a", shown: "a", chatReady: true, busy: false, spot: .elsewhere) == .create(open: false), "but never over what is being read")

        check(ChatGPTFixture.from(["VIOLET_CHATGPT_FIXTURE": "succeeds"]) == .succeeds && ChatGPTFixture.from([:]) == nil, "the ChatGPT fixture")
        check(OnboardingFixture.from(["VIOLET_ONBOARDING": "fresh", "VIOLET_ONBOARDING_PICK": "local"]) == OnboardingFixture(fresh: true, pick: .local), "the first-run fixture")

        if failures > 0 { print("\(failures) onboarding checks failed"); exit(1) }
        print("onboarding host: ok")
    }
}
