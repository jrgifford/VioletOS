# Violet Agent for macOS

The Mac companion for VioletOS. Open **Violet** in the sidebar to pair one physical phone. Either this Mac shows a one-time code and the phone reads it (**Scan the Mac's code** in Agent on the phone), or you show the phone's code to this Mac's camera. Then talk: the phone streams its microphone here, Violet hears it, answers, and speaks on the phone. Ask for an app and Violet first searches GitHub for public repositories with the `violetos` topic (`get_github_app`, [GitHubApps.swift](VioletAgent/GitHubApps.swift)), builds it and installs it on the phone. When nothing fits ("Make me a simple scorekeeper"), Violet starts a build task, compiles it in the app workspace, installs it on the phone, and announces when it is ready.

```sh
cd companion/mac
xcodegen generate
open VioletAgent.xcodeproj          # build and run in Xcode, or:
xcodebuild -scheme VioletAgent -configuration Release -derivedDataPath ../../build/mac-agent -allowProvisioningUpdates build
cp -R "../../build/mac-agent/Build/Products/Release/Violet Agent.app" ~/Applications/   # launch it from Finder
```

An app built directly in Xcode uses this checkout for its local tools.
Install Python 3.12 on the Mac before installing Speech from the app.
See [the release guide](UPDATER.md) to assemble a distributable app with its own interpreter.

## The window

Pass `--preview-only` to launch directly in compact Preview. The Preview menu also offers Hide chat, and its Show chat control restores the main window. These actions do not change saved sidebar visibility.

The window is your agent ([Sidebar.swift](VioletAgent/Sidebar.swift), [AgentView.swift](VioletAgent/AgentView.swift), [Composer.swift](VioletAgent/Composer.swift)), in a look drawn from references measured with extract-taste ([taste](taste): apple.com, 1x.tech/neo, truffle.net, gentle.systems, the ChatGPT iPhone app) and from ChatGPT's Mac app read with REA ([taste/chatgpt-study.md](taste/chatgpt-study.md)). The values are in [Style.swift](VioletAgent/Style.swift).

- **The window** has the Mac's own close, minimise and zoom buttons, set in from the corner in a 52-point bar, and the rounder corners the Mac gives a window with a toolbar (an empty unified toolbar under a hidden title, as ChatGPT's and Codex's windows have: `WindowChrome` in Style.swift).
- **The sidebar** sits flush on the window's left edge (it slides away and back). Only the place you are in is filled, and the fill changes at once (nothing slides). **New chat**, the way home; **Missions**; **Your apps**, a page of everything your agent made or is making for the phone, with the builds running now (a bar that fills as the build goes, the step it is on) and the ones that need you listed under it, each opening a page of its own with its steps, time and the one thing to do next; then **Chats**, this one (named by its first words, or by its mission, with a flag) and the earlier ones (rename or delete one from its context menu; a new chat puts the current one away; the agent keeps one memory per phone, so it still remembers them). At its foot: **You** (your ChatGPT sign-in and the settings) and light, dark or as the Mac is. Chats are kept per phone in `chats.json` in its folder ([Chats.swift](VioletAgent/Chats.swift)).
- **Missions** ([Missions.swift](VioletAgent/Missions.swift)): the **Leaderboard** on top (the top three with their GitHub faces and points, then you, once you give your GitHub name; **See everyone** for the rest), then the website's missions (apps, OS, security) with their points large. A mission opens in place on a spring (what taking it on means, its prompt, the repository) without its row moving. **Build** shows the ring a moment and starts a chat with the mission: a card with a flag stays at its top while the chat scrolls under it, with the mission, its points and where it stands; your agent builds an app mission, and plans the others with you for Claude or Codex.
- **The bar on top:** **Agent** and **Violet phone**, the **phone** key (⌘3) that opens the phone on the right, **Settings**, and light, dark or as the Mac is.
- **The phone on the right** ([Emulator.swift](VioletAgent/Emulator.swift)): the VioletOS emulator, live, in a panel that opens by itself when your agent starts building. It is the same QEMU phone `make phone` opens (`tools/run.py`, the handset's look), with this app as its viewer: a small script stands in for the SDL viewer, the app reads the 720 × 1600 frame straight from the guest's RAM and sends your clicks as touches. It needs the emulator built once (`make qemu-image`; the panel offers it, or a VioletOS folder that has it; `VIOLET_EMULATOR_ROOT` names one). `--emulator` starts it with the app; `VIOLET_EMULATOR_FRAME=FILE.png` writes the frame the app reads every few seconds, to check the viewer without a screen.
- **Violet phone** shows the paired phone’s connection and apps alongside the local Preview. Preview mirrors Home layout and supported app changes. It does not stream the physical screen.
- **Your apps** ([BuilderView.swift](VioletAgent/BuilderView.swift)): what your agent made (open one to follow it, **Test it** on the phone, or share it) and the apps Violet comes with.
- **Grounds** (Settings): aluminium, or Sage, Paper, Mist or Olive, taken from photographs with extract-taste ([taste/grounds](taste/grounds)): each keeps its photo's hue, lifted to a window's lightness, with ink tinted toward it (ink 13:1, soft 4.6:1, faint 3:1 on every surface), light and dark; and Slate, Graphite, Felt and Night, from dark photographs, where the dark tone is the photo's own. **Texture** lays a fine grain or a felt-like pile over the window at a few percent, drawn in code (no image files). Coloured grounds have no glass: solid surfaces and hairlines.
- **Real builds:** an app asked for in the chat, or an app mission's **Build**, goes to the phone's real builder (`AgentModel.buildApp`: the Codex builder writes and checks it in the phone's app workspace and Violet Agent installs it, as a mission from the phone's Missions app is). It needs a paired phone; the emulator is one (on its Home, Ask the agent, then Connect to this Mac). The build's steps are what the builder says it did, and **Writing it** / **Wrote it** open the source as it is written. While it builds the ring works with its comet.
- **Without a phone**, Build it starts the emulator and has ChatGPT write the app's source on this Mac: a request with Violet's app guide and its example app, answered in text (so it needs none of Codex's tools), streamed into a live code panel under the build's steps (click it for the whole file) and saved as `apps/NAME` in a copy of the phone builder's workspace. The phone's own builder builds and installs it once a phone or the emulator is paired; that builder runs Codex's tools, which need its code-mode helper (`codex-code-mode-host`), not in the pinned CLI bundle yet.
- **Proposals:** once per app (only the latest card of an app stands, none once it is being built); when you want an app, ChatGPT says what it would make and ends with a build line the chat turns into a card: its name, what it is, and **Build it** with a phone paired, otherwise **Build it on the emulator** and **Pair your phone**.
- **With no phone's agent** ([MacChat.swift](VioletAgent/MacChat.swift)): the chat goes straight to ChatGPT through the signed-in Codex app server (the builder's sign-in, on your ChatGPT plan), a read-only thread with no tools, so Violet talks on this Mac before a phone is paired. Not signed in, it offers **Sign in to ChatGPT**, which opens the default browser once on ChatGPT's sign-in page; Violet notices when it is done and comes back connected. Until then the button reads **Cancel sign-in**, and a sign-in that did not finish offers **Try again** with a plain reason. No Terminal opens: the app uses the Codex app server's own login (`account/login/start`), and a Mac already signed in is left as it is ([CodexLogin.swift](VioletAgent/CodexLogin.swift), checked by [Tests/CodexLoginHost.swift](Tests/CodexLoginHost.swift) against a fake app server).
- **Settings:** the look (**Studio**, the default, after a round-key keyboard and a white vault app measured into [taste/studio](taste/studio): pure white (black in the dark), flat grey tiles a hair apart instead of hairlines, black round keys, no glass and no shadows; **Liquid glass**, rounded with Apple's glass, or **Violet**, the brand's: tight corners, solid surfaces and hairlines, no glass), the talk key's colour (black, the brand's red, or orange), the appearance, where the ring stands, and automatic update checks ([UPDATER.md](UPDATER.md)). The dark mode is a neutral charcoal (#1c1c1d, the sidebar #151516). The large words are Space Grotesk Light (SIL Open Font License, bundled). Shortcuts: ⌘N new chat, ⌘1 Agent, ⌘2 Violet phone, ⌘, settings, ⌃⌘S the sidebar; New chat shows its shortcut under the pointer.
- **Home:** the agent's ring over a greeting in Space Grotesk Light, the composer in the middle and the richest app missions under it; one click takes one on. The first message sends the composer gliding to the bottom as the conversation opens.
- **The conversation** keeps one edge: everything the agent says starts where the composer's text starts, and your messages end on its right edge. Your words lift out of the composer; the agent's are set as the finished reply will be (same face, spacing and width) while its newest words fade in out of a light blur, so nothing re-flows when it is done, and the room for its keys is kept while it writes; a finished turn folds into "Worked for 6s"; under the latest reply sit **copy**, **read aloud** (the Mac's voice) and **try again** (earlier replies show copy and read aloud on hover); when you scroll up, a key brings you back to the latest; on the right edge, a line for each thing you asked: the lines swell under the pointer, one card says what you asked and how the answer began and glides from line to line, click to go there; builds show as step pills with **Watch it on the phone**, which opens the phone on the right; a yes it needs is a card (drawn; the voice server does not ask yet).
- **The ring** ([Ring.swift](VioletAgent/Ring.swift), a port of `ring()` in the site's `osagent.js`) stays with the agent's latest reply, thinks there with its comet, speaks there word by word, rests there, and glides down to the next reply; from home it fades into the conversation rather than flying across. Three placements to compare from the bar: beside the reply on the left, above it, or above it with the agent's name.
- **The composer:** what you write on top; under it **+** (photos and files, or drop them on the composer; sent as their paths on this Mac) on the left, and on the right the **model** (**Answered by** Violet, ChatGPT or Bro, with the chosen one’s models under it and, beside it, how hard the model thinks), **dictate**, and **voice chat**, which turns into **send** as soon as there is something to send. Return sends, even while the agent works; Cmd-Return queues the message until it is done (it waits on a tray joined to the composer's top, with **Send now**); Shift-Return or Option-Return starts a new line. While you dictate, the microphone becomes five bars that move with your voice (the voice chat key wears the same five bars at rest) and your words come into the composer in grey italic; Esc stops.
- **Voice chat** ([VoiceChat.swift](VioletAgent/VoiceChat.swift)): hands-free on this Mac. It listens, sends when you pause, speaks the reply with the Mac's voice and listens again. It is the same conversation: what you are saying stands in the chat as you say it and becomes your message when you pause; the reply is written there and spoken (click the composer while it speaks to interrupt). The composer says what is happening, with mute and End under it; if recognition stops after a quiet while it starts again, and if no answer comes in 90 seconds it listens again; the ring grows in place over the composer (from 12% on a spring, as Codex's orb does; the big one stays on an empty chat), and listens to your real level, thinks and speaks. Launch the app from Finder, Xcode or `open` for dictation and voice chat: started straight from a shell, macOS holds the shell's app responsible for the microphone and closes Violet when it asks.

`--preview SCREEN` opens the window with made-up data, but what you send there is answered by ChatGPT on this Mac when Codex is signed in (not while photographing); mission builds stay made up (`unpaired`, `pairing`, `apps`, `home`, `working`, `done`, `pair`, `builder`, `chat`, `phone`, `missions`, `mission`; take on an app mission and a made-up build runs step by step until the app is on the phone; on `home` you can type and send; `--voice` opens it in voice chat, muted; `--voice-say "…"` says the words as if into the microphone and runs the whole talk silently, logging each step; and try dictation and voice chat; add `-appearance dark` for dark), in a window of its own when another copy of the app holds the main one. `--snapshot DIR --snapshot-screens a,b,c [--snapshot-size WxH]` draws each screen into `DIR/a.png` … off screen, without Screen Recording access, then quits ([Snapshot.swift](VioletAgent/Snapshot.swift)). [screenshots](screenshots) holds them.

**First run.** A Mac that has never used Violet Agent opens on one screen, *Choose your models*: Local, ChatGPT, or Both ([Onboarding.swift](VioletAgent/Onboarding.swift) holds the rules, [OnboardingView.swift](VioletAgent/OnboardingView.swift) draws them, [Tests/OnboardingHost.swift](Tests/OnboardingHost.swift) checks them). Local models need Apple silicon, 32 GB of memory and 20 GB free; where they cannot run the screen says why and ChatGPT is the path. ChatGPT connects on the same screen and opens the app as soon as it is signed in, also with Both; the local download starts when setup ends and is followed from the sidebar's *Local models* item, which opens Settings → Models. Setup never asks for a phone: it ends on the Violet tab, where pairing and the emulator are. The choice is kept in `onboarding.json` in the profile's support folder; a Mac with a saved pairing, an earlier chat or a ChatGPT sign-in is an existing user and never sees it. To look at it without touching anything real: `VIOLET_ONBOARDING=fresh` (first run whatever is on disk, nothing written; `VIOLET_ONBOARDING_PICK=local|chatgpt|both` chooses), `VIOLET_MAC_FIXTURE=supported|memory16|intel|lowdisk`, `VIOLET_CHATGPT_FIXTURE=signedOut|signedIn|succeeds|cancels|fails|missing` (no Codex, no browser) and `VIOLET_MODELS_FIXTURE`; with them `--snapshot-screens` takes `choose`, `connecting`, `violet`, `missions`, `home` and `models` on the real window.

Building from a checkout on an iCloud-synced Desktop: codesign refuses the Finder information iCloud adds to new bundle folders, so give `xcodebuild` a `-derivedDataPath` outside it. Without `build/shield`, xcodegen still lists the Core ML packages and the build fails; run `make shield-train` first, or generate from a copy of `project.yml` without those three entries.

## One handset per app instance

The Mac can keep a local emulator and one physical Violet connected. The same physical pairing owns the connection indicator, Home sync and Send destination. A phone going offline never selects another phone.

- A single existing pairing carries over. If an older installation remembers multiple handsets, open **Violet** and explicitly choose the one to keep connected. The other saved records stay inactive. No phone is picked by connection order.
- **Replace phone** keeps the current pairing until a new handshake succeeds and is saved. Cancel to leave it alone.
- **Unpair** on the Mac or **Settings → Agent → Unpair Mac** on the phone removes local trust after confirmation. When the other device is offline it may still show the old pairing. Remove it there too. Unpairing keeps apps and local files. It also revokes the handset’s screen access permission when the phone processes the unpair.

### Testing three phones on one Mac

Use separate support directories and launch a new process for each. The example uses the installed app. Substitute the path to a test bundle for pre-release testing.

```sh
for number in 1 2 3; do
    directory="$HOME/Library/Application Support/Violet Test $number"
    mkdir -p -m 700 "$directory"
    open -n "/Applications/Violet Agent.app" --args --support-dir "$directory"
done
```

Pair one phone per window, and reuse the same directories on subsequent launches. Quit the test instances before running the loop again. Each directory holds a separate identity, chats, app workspace and Preview disk. The test identity lives in a private file in that directory instead of the login Keychain. Never copy pairing files between instances. These are development profiles under the same macOS account. They do not isolate mutually untrusted users.

To check routing, change **Home screen → Layout** on one phone, verify only its visible Mac window changes, quit that instance, restore the layout while it’s closed, then relaunch it. Check that it reconnects and restores the layout without another scan. Test Cancel and confirm separately on both unpair dialogs. Verify physical taps on the handset as well as software-driven UI tests.

Choose **Set up GitHub** to publish and share your app’s source code. While GitHub is signed out, a gold-outlined card appears above the conversation when you scroll past the setup carousel. GitHub is also available in **Advanced Options** and the selected phone’s **Settings** tab. Finish GitHub sign-in in Terminal. Violet Agent bundles GitHub CLI 2.106.0 and shares the publishing account with the voice server.

Pair a handset provisioned for Chariot publishing to publish a backend or see its usage in Settings. The handset authorizes each request over the encrypted pairing link. **Advanced Options** shows whether Chariot accepts the connected phone’s authorization. The builder writes `servers/NAME/worker.mjs` and receives the published revision and HTTPS URL. Reuse the same app key and record IDs on updates. See the [phone publishing protocol](../../docs/agent-protocol.md#chariot-publishing-over-the-paired-link).

## Voice & Inference Modes

Violet Agent supports three modes (configured in **Advanced Options**):

1. **Local Inkling (default):** Runs the local MLX voice server ([voice](voice)) with Inkling 2 Mini ([NanoServer.swift](VioletAgent/NanoServer.swift)) for all conversation, tools, screen inspection, and local app builds ([violet_builder](violet_builder)). No Codex CLI or ChatGPT account needed. Pass `--local-inkling` to force this mode even when signed into Codex.
2. **Local Inkling + Codex CLI:** Choose **Sign in with ChatGPT…** in **Advanced Options**. Violet Agent bundles Codex CLI 0.167.1 and Node.js 24.24.0; a Codex CLI you installed yourself is used when present. Inkling 2 Mini handles fast local conversation while Codex CLI (GPT-6.1 Terra) handles complex turns, phone vision tasks, background journal, and app builds. Codex sign-in lives in `~/Library/Application Support/Violet Agent/Codex` and is shared across phone profiles.
3. **Bro (`pixel-voice`):** Switch **Voice Backend** to **Bro (Pixel Voice)** in **Advanced Options** to stream audio directly to `wss://127.0.0.1:9443/violet/voice` via [BroAgent.swift](VioletAgent/BroAgent.swift), bypassing the local Python voice server completely. Mac typed replies, their progress, and confirmed installs after a call require the matching [Pixel Voice server patch](voice/bro-chat.patch). In a Pixel Voice checkout, run `git apply --check /path/to/bro-chat.patch`, apply it, then run `node --test server/watch-voice.test.mjs server/violet-bridge.test.mjs` before restarting the service.

### Choosing the model

**Answered by** in the composer lists the models of your ChatGPT account, and, for Bro, the models its tasks can run on (Bro’s voice stays the same). The choice applies from the next message: a reply being written ends on the model it began with. It is kept per ChatGPT account, and separately for Bro’s tasks. With nothing picked, ChatGPT answers with GPT-6.1 Terra on Medium while speech is running (spoken or typed), and with GPT-6.2 Sol on High when it is not; Bro uses its own setting. App builds use their own model.

A choice is never replaced by another model. When the account no longer offers it, it stays selected, is shown as unavailable, and nothing is sent until you choose again; what you wrote and what waits in line stay. When OpenAI answers with another model than the one asked, the chat says so. If Codex stops during a reply, the chat says so and nothing is sent again by itself; the next message opens a new Codex thread on the same account and model, with what was said so far. After you sign in to a different ChatGPT account, start a new chat: what you and Violet said under the old one does not go to the new account, also when you open that chat again. The voice agent’s journal follows the same rule, with two limits: what Violet has noted about you from it (likes, plans, preferences) stays and is shared with the new account, and a journal from before accounts were recorded counts as the first account’s that uses it, unless the Mac app saw the account change. A phone that Violet or Bro answers keeps its conversation, unless the new chat is started in that phone’s own window; words from the old account then go only to the model on this Mac.

The list is fetched after sign-in, when the menu opens on a list older than ten minutes, after a refusal, and by **Refresh models**. [ModelSelection.swift](VioletAgent/ModelSelection.swift) holds the rules, checked by [Tests/ModelSelectionHost.swift](Tests/ModelSelectionHost.swift), [Tests/MacChatHost.swift](Tests/MacChatHost.swift) (the chat typed on the Mac, against a fake Codex), [Tests/BroTaskModelHost.swift](Tests/BroTaskModelHost.swift) (with the code of the Bro patch) and [Tests/VoiceModelContractHost.swift](Tests/VoiceModelContractHost.swift) (through the real voice server to a fake Codex). Choosing a model for Bro’s tasks needs a Pixel Voice server that answers `GET /violet/task-models` and takes `violet.task_route` for the connection. [bro-task-models.patch](voice/bro-task-models.patch) holds the modules that do this and their tests; joining them to the server’s own dispatch is done in that server, which is not in this repository. With a server that does not offer it, Bro keeps its own setting.

Set up the local voice environment (Silero VAD, Smart-Turn, Nemotron/Parakeet ASR, Phonon TTS) with `companion/mac/voice/setup.sh`. It creates `build/voice-env`. Set `VOICE_ENV` to use a different environment. macOS asks for camera access if you scan a pairing code with the Mac.

## Voice Server (`companion/mac/voice`)

Each online phone has a worker for microphone gating, conversation, transcripts and device calls. Workers share the speech daemon over private Unix sockets. It schedules recognition ahead of synthesis and keeps streaming recognition and playback state separate for each connection. A quiet phone sends no inference requests. Local Inkling uses one nanoattention server and receives the calling phone’s bounded conversation history. Nanoattention manages its own language-model cache and GPU scheduling.

| Piece | Role |
| --- | --- |
| [host.py](voice/violet_voice/host.py) | Per-phone worker with a CPU VAD, phone proxy, journal and conductor over stdin/stdout frames |
| [transport.py](voice/violet_voice/transport.py) | Audio transport between Violet Agent's framed link and the local speech pipeline |
| [conductor.py](voice/violet_voice/conductor.py) | Conversation conductor with VioletOS tools (`find_apps`, `build_app`, `open_app`, `list_apps`, `remove_app`, `share_app`), local Inkling routing, and single-app task guard |
| [local_inkling.py](voice/violet_voice/local_inkling.py) | Inkling 2 Mini chat, tool execution, and multimodal screen inspection client over NanoServer |
| [model_daemon.py](voice/violet_voice/model_daemon.py) | Shares ASR, turn detection and Phonon weights, and keeps each worker’s streaming state on its own private socket connection |
| [phone.py](voice/violet_voice/phone.py) | VioletOS phone proxy and screenshot/touch `VisionSession` |
| [codex-bridge](voice/codex-bridge) | Minimal Node.js stdio bridge to `codex app-server` and Google Antigravity (`agy acp --stdio`) |
| [scripts](scripts) | Standalone non-voice helpers: `companion_accounts.py`, `publishing_account.py`, `github_source.py`, and `share.py` |

On startup, the Agent tab restores up to 200 recent transcript entries from the profile. Voice server state lives in the phone’s `voice` folder: `identity.json` (name and voice), `journal/` (diary and memory), `transcripts/`, and `violet-instructions.json`. The default assistant name is **Violet** (rename anytime via **Rename…**, `--name`, or by asking). Interrupting works by tapping the circle on the phone, saying "wait", or talking over Violet. `voice.log` in the phone’s directory is the voice server log.

## Connect the emulator on this Mac

Build the companion and run `make emulator` from the same checkout. In the emulator, open **Violet Agent** and click **Connect to this Mac**. The companion and emulator use the existing encrypted Agent pairing over a relay bound to Mac loopback. The emulator appears as a separate phone in Connected Phones and can stay connected alongside a handset.

Violet Shield is off until it is turned on in the phone's Settings › Phone Link. The phone says so in its hello (`"shield"`) and in a `shield` message when it changes; until then the Mac loads no model, runs no Shield timer, ignores `0x31` records, and writes neither `shield-status.json` nor `shield-verdicts.jsonl`. The emulator's Sentinel reaching `sentinel.violet` through the relay turns it on too (the emulator connects only when its own Settings has it on). The **Violet Shield** tab shows the Sentinel link and model verdicts. Signed warnings appear in the Shield badge on VioletOS Home. The Mac serves the emulator's Sentinel and TCP relay. Run `make shield-train` or place the trained model packages and tokenizer in `build/shield` before running `xcodegen generate` to include Core ML scoring. Built-in checks can still warn when the model is unavailable. Use the same checkout and `VIOLET_SHIELD_KEY` (if set) for the VioletOS image and Mac companion so they share the pinned public key. A Moto paired with this Mac sends Shield telemetry over its encrypted Agent connection, including when Violet Relay on an iPhone provides Phone Internet. The Shield window builder and its tier-0 rule (`ShieldWindows.swift`) have host tests in `Tests/ShieldRelayEvidence.swift` and `Tests/ShieldTier0.swift`; `make test-unit` runs them on macOS (`Tests/shield_host.sh`).

For paired Agent telemetry, Sentinel polls the active TCP proxy over an authenticated SOCKS connection to `shield-flows.violet:7001`. The Mac and iPhone relays return the connecting peer’s targets, byte counts and flow ages. Sentinel forwards each snapshot with its boot-relative sampling time over the encrypted Agent session. The Mac matches it against kernel timestamps and writes the observer name to `shield-status.json` as `flow_observer`. Direct Wi-Fi, older relays and expired observations leave the cross-check unknown. A partial snapshot can corroborate a listed connection. Only a complete snapshot can establish a missing one.

## How it fits together

| Piece | Where |
| --- | --- |
| Pairing, keys and the encrypted link | [Secure.swift](VioletAgent/Secure.swift), [PhoneLink.swift](VioletAgent/PhoneLink.swift), [docs/agent-protocol.md](../../docs/agent-protocol.md) |
| The relay connection (the Chariot service or a local relay) | [Relay.swift](VioletAgent/Relay.swift), [tools/chariot-relay](../../tools/chariot-relay) |
| Identity and paired phones, in the login Keychain | [Store.swift](VioletAgent/Store.swift) |
| Voice backends (Local Inkling / Codex / Antigravity / Bro) | [VoiceAgent.swift](VioletAgent/VoiceAgent.swift), [BroAgent.swift](VioletAgent/BroAgent.swift), [NanoServer.swift](VioletAgent/NanoServer.swift), [voice](voice) |
| App builders (Local Inkling, Codex, or Antigravity) | [LocalInklingBuilder.swift](VioletAgent/LocalInklingBuilder.swift), [violet_builder](violet_builder), [Codex.swift](VioletAgent/Codex.swift), [Antigravity.swift](VioletAgent/Antigravity.swift) |
| Host identity, pairing and shared services | [HostModel.swift](VioletAgent/HostModel.swift) |
| Per-phone orchestration, installs and timings | [AgentModel.swift](VioletAgent/AgentModel.swift) |
| The camera scanner, and the code this Mac shows | [Scanner.swift](VioletAgent/Scanner.swift), `PairSheet` in [VioletAgentApp.swift](VioletAgent/VioletAgentApp.swift) |
| The direct UDP path (STUN, hole punching, ordered delivery) | [Direct.swift](VioletAgent/Direct.swift) |

**Sharing apps.** Ask Violet to publish a named app to GitHub. It uses the publishing account in Settings and tags the public repository `violetos`. The repository has the Python or Rust client at its root. A full-stack app also includes `backend_url.txt`, `server/`, and build instructions. To install it for another user, the companion fetches the source and builds the client directly against `backend_url.txt` without redeploying the server. Sharing again updates the published source files. Newly paired phones use a phone-specific suffix in GitHub repository names. An upgraded single-phone installation keeps its original repository names. The per-phone publishing setting controls both GitHub sharing and Chariot backend releases.

**Violet’s instructions.** Open the selected phone’s settings to edit speaking style, follow-up behavior, and app search and building guidance, including before sign-in. Save applies the edit to the next conversation. Restore defaults clears the profile override.

The Mac warms the shipped Rust and Python examples and Cargo cache once in `build/agent-workspace-template`. On the first build for a phone, it clones this template into that phone’s `workspace/` under Application Support. APFS shares the initial file blocks. When upgrading a single-phone installation, the companion also copies that phone’s existing app, backend and GitHub project directories. [Workspace setup](../../tools/agent_build.py) · [Builder instructions](../../tools/agent-workspace/AGENTS.md)

Builds run in arrival order and install over the requesting phone’s encrypted link. The phone reports its architecture for native Rust builds. Python builds exercise the generated app on a fake display before installation. Builder processes start on demand and stop after ten minutes of inactivity. On Macs with at least 64 GB of memory, set `VIOLET_MAX_BUILDS=2` to run two builds at once. The companion installs Python with the first Python app on phones that lack it, and upgrades older runtimes when installing an app that requests network access (`build/python-package-https-v1-aarch64.vgz`, or `build/python-package-https-v1-aarch32.vgz` on 32-bit, about 6 MB, made by [tools/build_python_package.py](../../tools/build_python_package.py) when missing).

**Your own system.** A system applied to Preview from a VioletOS checkout (`emulator_os_apply`, with files built in that checkout) can also go to a Moto G Play 2024 over the same link: choose *Review & Send* in Preview. After you accept the offer on the phone, Violet Agent builds the same source for it with [tools/owner_os.py](../../tools/owner_os.py), in the version the phone runs now, signs it with this Mac's key and shows a code. Approve it on the phone only if it shows that code. The phone installs it beside the system it runs, starts it at its next restart and goes back by itself if it fails in about its first 20 seconds, which can pass before you unlock it. After that, going back is in Settings > Updates on the phone; a build whose Home and Settings do not open needs the cable, to select the other slot in Fastboot. The phone can also [try it first](../../docs/developing-on-your-violet.md#try-it-first): *Review & Send* then shows that it is being tried, that it was kept or that the phone went back, and sends nothing else to that phone meanwhile. A changed checkout is refused, so the phone gets what was tried. A build that needs firmware this Mac lacks stops, or says what the phone will be without. The sources bundled with the app cannot build a phone image. [OwnerOSInstaller.swift](VioletAgent/OwnerOSInstaller.swift) · [Messages](../../docs/agent-protocol.md#a-system-from-the-mac)

**Direct path.** Once the phone is online the two look for a direct UDP path and use it when they find one; the window says *Direct path to the phone* or *Through the relay*. Details in [docs/agent-protocol.md](../../docs/agent-protocol.md#direct-path).

**Logs and timings** for each phone are in its own directory in `phones/`, including `agent.log`, `voice.log`, `status.json` and `timings.jsonl`. Shared model and setup diagnostics are in the parent support directory.

## Testing without a person

Phone-specific command-line actions target the key in `--pair CODE` the phone that scans `--show-code`, or the sole saved phone. Use a separate `VIOLET_AGENT_PROFILE` for tests.

| Flag | |
| --- | --- |
| `--pair CODE` | pair with the code a phone printed (`agent: pairing code …` in its log) instead of the camera |
| `--show-code` | show this Mac's code at once; it is also written to `pairing-code.txt` and `pairing-code.png` in the support folder until a phone pairs |
| `--relay URL` | the relay this Mac's own code names (else `VIOLET_AGENT_RELAY`, else `https://relay.chariots.sh`) |
| `--no-direct` | keep to the relay (`VIOLET_AGENT_STUN=off` does too; `VIOLET_AGENT_STUN=HOST:PORT` names another STUN server) |
| `--wait-direct` | with `--install`, install once the direct path is open (or after 20 s) |
| `--backend local\|bro` | choose the voice backend (`local` or `bro`) |
| `--local-inkling` | force 100%-local Inkling 2 Mini mode even if Codex CLI is signed in |
| `--say TEXT` | send a typed request once the phone is online; repeat it for more, `--say-gap SECONDS` apart (10 by default) |
| `--say-after-install TEXT` | a typed turn once an app (not Python) is installed (tests) |
| `--install NAME=PATH` | install a built program once online (repeatable; a Python script installs Python first if the phone lacks it) |
| `--record-mic` | keep the phone's microphone stream as `mic.wav` |
| `--no-speech` | no voice server at all |
| `--name NAME` | the agent's name, for a new profile |
| `--unpair`, `--unpair-remote` | forget the phone here, or tell the phone too |

`VIOLET_AGENT_PROFILE=test` keeps a separate identity; `make test-agent` pairs with the phone in QEMU through a local relay, installs a program, restarts the phone, checks the program is still there and runs, and unpairs. `make test-voice` runs the voice server end to end in QEMU. Host unit tests live in `companion/mac/scripts/test_*.py` and `companion/mac/voice/violet_voice/tests/test_*.py`.

## Locomo Music

1. Build and open Violet Agent on an Apple-silicon Mac with macOS 15 or later. Click **+** next to the tabs, then **Set Up Locomo Music**. The companion downloads and verifies the [signed Locomo Music 0.1.14 release](https://github.com/wonderdawg/locomo-music-releases/releases/tag/v0.1.14), installs it in your Applications folder, and opens it to prepare its local models. Setup uses Homebrew to install ffmpeg if needed. The model download is about 10.9 GB and Locomo requires 16 GB free.
2. When setup finishes, the **Locomo Music** tab appears and stays enabled for that companion profile. Click **Enable One-Tap Generation…** and grant Violet Agent Accessibility access in System Settings if you want the companion to press Locomo’s controls automatically.
3. On a Moto running the updated VioletOS Agent and Music apps, connect the phone to Wi-Fi and pair **Violet Agent** with the Mac using the QR flow above. For QEMU, run `make emulator` from the same checkout, then open **Violet Agent → Connect to this Mac**. Launch the Mac companion with `VIOLET_AGENT_PROFILE=emulator` if you want to keep a separate handset pairing.
4. Return to Home and open **Locomo Music**. In **Generate**, choose a station and song length, then make one song or start an automatic run. **Overnight** arms Locomo's own batch when the Mac is on power and idle. The first finished track plays on arrival. The rest of an automatic run appears in the Mac library as Locomo finishes it. The Mac serves one generation request at a time across phones and streams each result back to its requester. The library is shared. Each phone sees its own generation status and controls its own station or overnight batch.
5. In **Library**, search song titles or stations, browse **Favorites** or **Mac Library**, or choose **Cloud Songs** for the streamed Glass Orchard album. Tap a track to play it. **Refresh** fetches the latest page from the Mac.

The smoke test uses a separate pairing and disposable QEMU disk. Build the Mac companion in Debug under `build/mac-agent` and run:

```sh
make test-locomo LOCOMO_APP="/Applications/Locomo Music.app"
```

## Metered Chariot publishing

The fulfillment station can use `services/usb-diagnostics/host/provision-publisher` as its handset adapter with the private Chariot station tool. Build the matching handset image and host USB tool first. Moto G Pure uses `build/moto-package` and supports `VIOLET_USB_PORT`. For Moto G Play 2024 set `VIOLET_PUBLISHER_BOARD=fogona` and build `build/sel4/fogona/fogona-host` per the board guide. Select a handset with `FOGONA_LOCATION` when several are connected. The adapter accepts the station JSON on stdin. The handset verifies the stored code and waits for the storage commit before acknowledging the write. Flash each phone with the common image before provisioning its individual code. A phone nobody has set up takes its key as it is; one with a passcode, a paired Mac or a key takes another only while **Settings › USB access** is on. The adapter then ends with exit code 4 and the reason on standard error.

In **Settings → Chariot**, sign in with the managed CLI. First pairing with a provisioned phone can claim an unused workspace for the signed-in publisher. Under **App publishing**, link again using the paired phone, or scan/type the paper recovery code. Relinking replaces the previous companion grant. Both codes remain reusable. A failed exchange can be retried with the same code. The companion keeps the publishing grant and pending request identity in the login Keychain under the signed-in publisher's identity.

To publish an existing ES module, enter its stable backend app key and choose **Publish JavaScript module**. The result is the app's HTTPS URL. The companion remembers the returned app revision. On a replacement Mac or after an edit elsewhere, supply the known current revision explicitly. A conflict leaves the deployment untouched. The existing deploy tool also accepts a prepared `servers/NAME/worker.mjs`. Python server projects retain their existing deployment flow.

Chariot forwards visitors to the published handler. Each app decides which routes are public and how to authenticate visitors on protected routes. A VioletOS app can call a public route with its existing HTTPS client:

```python
import violet
origin = "https://<published-label>.apps.chariots.sh"
status, data = violet.https_request("GET", origin + "/items")
```

Rust apps use `violet::http::get` or `violet::http::request`. Keep publisher credentials in the companion. For a read-only production smoke test, send an ordinary GET to the [public Chariot checkpoint](https://af5e6395ec133947d0faa3e4dcbe1b6418725f119.apps.chariots.sh/checkpoint) and check for HTTP 200 and a checkpoint status of `Verified`.
