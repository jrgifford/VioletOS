# Developing on Your Violet (Release vs. Local Dev & OTA)

Violet is built for people who both **use** their phone every day and **modify** it. Because every Violet owner can hack on the OS and submit pull requests, VioletOS uses a clean two-track signing and update model so you can develop freely without breaking production security or losing your data.

## Quick Summary: Which Track Do You Need?

| What you want to change | Track | USB flash needed? | Stays on official OTAs? |
| --- | --- | --- | --- |
| **Apps** (new or modified apps via Violet Agent Mac app, Store, or GitHub) | **Official Release OS** (`VIOLET_RELEASE=1`) | **No** | **Yes** |
| **OS** (seL4 kernel, supervisor, system services, drivers, Home/Settings/system apps) | **Local Dev OS** (`VIOLET_RELEASE=0`) | **Yes** (trial in RAM or flash a boot slot) | **No** (isolated on your local dev key until you flash back to Release) |

---

## Track 1: Building & Testing Apps (Stay on Official Release OS)

If you are building or modifying apps through the **Violet Agent** Mac app, the **Store**, or your own GitHub repo:

See [Store versions and provenance](store-releases.md) for release metadata and install policy.

- You do **not** need to flash your handset or leave the official release channel.
- Your phone keeps running the signed **Release** image (`VIOLET_RELEASE=1`), stays paired with your Mac, and continues receiving official over-the-air updates automatically from `https://downloads.tellviolet.com/os/fogona/feed.json`.
- Test your changes in the bundled QEMU emulator first, then send or install them to your physical Violet when ready.

---

## Track 2: Modifying VioletOS Itself (Local Dev Builds)

If you are changing the kernel, supervisor, drivers, compositor, runtime, or built-in system apps:

1. **Build locally (`VIOLET_RELEASE=0`, the default):**
   - Standard local builds (`targets/moto-g-play-2024/build.py`, `./violet-moto`, or `tools/violet_dev.py`) automatically generate a machine-local ECDSA P-256 **developer signing key (Key ID 2)** at `build/sel4/<target>/developer-signing.pem`.
   - You never need the production private key to build, test, flash your own phone, or open pull requests.
2. **Test safely in RAM first (optional):**
   ```sh
   ./violet-moto trial
   ```
   This boots your image in RAM over Fastboot without modifying either boot slot. A reboot returns cleanly to whatever was already installed.
3. **Flash your local dev build over USB:**
   ```sh
   ./violet-moto flash --apply
   ```
   Flashing `boot_a` (or `--slot b` for `boot_b`) **preserves your `/data`, installed apps, saved Wi-Fi, and Mac pairing**.
4. **Iterate quickly:**
   - Turn on **USB access** on the phone: **Settings › USB access**, then **Allow** on the phone's question, and your passcode if you have one. It is off on every image, dev builds too. Until it is on, `fogona-host` can only find the phone, read a short health status and restart it; logs, screenshots, touches and app installs are refused. It stays on after a restart once the phone is unlocked, so turn it off when you are done.
   - While the passcode pad or one of the phone's own questions is up, the computer can neither see nor touch the screen: answer those by hand. A bench phone that nobody carries can run a test image that lifts this (`VIOLET_TEST_USB_PROMPTS=1`, refused with `VIOLET_RELEASE=1`; see [USB access](../targets/moto-g-play-2024/README.md#usb-access)).
   - On a Moto G Pure, USB access also allows signed component hot-push with your local Key ID 2.
   - A tool the phone refuses ends with exit code 4 and one sentence that says what to do on the phone (turn on USB access, unlock it, or answer its question first).
   - See `tools/violet_dev.py` for the fast local preview + handset loop.

### Installing your build without the cable (Moto G Play 2024)

A build of your own can also be installed as a full-system update into the other boot slot, signed by a key of yours instead of one the phone pins:

```sh
python3 tools/ota_bundle.py fogona --owner-key key.pem --owner-name "Studio Mac" -o build/ota/own.vota
```

- The manifest has **Key ID 3** and carries your public key (P-256) and the Mac's name. This works on a Release image too: the phone pins nothing new and keeps nothing of your key.
- The phone asks **"Install a system from Studio Mac?"** with a code for the key, `XXXX-XXXX`, and then for the passcode, if one is set. The same command prints the code: allow it only if the two match.
- The yes is for that one build. A changed build, another key or a restart of the phone before it is installed needs a new one.
- It must be built with `VIOLET_SYSTEM_VERSION` equal to the phone's running version or higher. Use the same version to stay able to return to the official system of that version.
- It starts as a trial like any update and your `/data` stays. [What goes back by itself](#what-goes-back-by-itself-moto-g-play-2024) covers a system that does not get through about its first 20 seconds, which can pass before you unlock it. After that it is kept, also when Home or an app does not work.
- From then on going back to the system in the other slot is in **Settings > Updates**, again after asking on the phone's screen. If neither Home nor Settings opens, it needs the cable: select the other slot in Fastboot (`fastboot set_active a` or `b`) and reboot.

#### Try it first

When the build comes from Violet Agent on the Mac, the phone's card offers **Install** and **Try it first**. Install stays the default. A build you only try goes back by itself:

- It asks for the same approval and passcode as installing.
- After the restart, the card on Home says **Trying it. Restart to go back**. Any restart, also after an empty battery, starts the system from before again. If the build freezes, hold Power to restart.
- To stay on it, tap **Keep** on the card or **Keep this system** in **Settings > Updates**. Both can be used about 20 seconds after the start, when the phone has found that the system runs well. **Go back now** restarts the phone.
- **Files stay.** What you write, change or delete while trying is the same `/data` both systems use, and it is not undone. A build that changes how data is stored can leave it in a form the older system does not read, so back up first if you test that.
- **USB access** works as usual while you try a system, and it is one switch for both: turn it on or off during a try, and it stays so after going back. Only systems that have the switch go by it: one built from an older checkout does not show it and answers the cable as it always did, and once you unlock it with a passcode, USB access is off when you are back and has to be turned on again. **Install**, **Try it first**, **Keep** and **Go back** need a tap by hand: for a minute after a computer on the cable touched the screen they only say that a computer tapped them.
- While you try a system the phone takes no update, no other build and nothing from **Review & Send** on the Mac. An app the agent makes for you still installs, and it stays like any other file.
- Afterwards the phone says **Back on the system from before**. If the build stopped before it was found to run well, it says that it stopped early.

It needs a system that knows about trying on both sides: the one the phone runs, and the build, which must have the USB access switch too. Violet Agent offers it only then. An older build would keep itself without asking. One exception is known: a phone that is off and is started by plugging in its charger may start the tried system once more.

---

## Key Pinning & Security Model

VioletOS pins its trusted signing keys inside the boot image (`image/packages/sign.py`) and enforces them in the seL4 supervisor (`system/package-manager/verify.rs`):

| Property | Official Release / RC (`VIOLET_RELEASE=1`) | Local Dev (`VIOLET_RELEASE=0`) |
| --- | --- | --- |
| **Pinned signing key** | Release Root public key (**Key ID 1**, `image/keys/release-root.pub.pem`) only | Local developer key (**Key ID 2**, `build/sel4/<target>/developer-signing.pem`) **plus** Release Root (**Key ID 1**) |
| **Private key location** | Held offline by Immortal Protocols (never committed to git) | Local to your build directory (gitignored) |
| **Accepts official OTAs?** | **Yes** (`downloads.tellviolet.com/os/fogona/feed.json` or RC channel) | **Yes, if you tap Install** on a higher-version official release (because Key ID 1 is also pinned), letting you return to official OTAs without USB; to keep a dev phone offline from official feeds, set `VIOLET_UPDATE_URL=""` |
| **Logs, screenshots, touches and app installs over USB** | Off until you turn on **Settings › USB access** | Off until you turn on **Settings › USB access** |
| **Signed component hot-push (Moto G Pure)** | Disabled | With USB access on (requires matching local Key ID 2 signature) |
| **System version floor** | Explicit `VIOLET_SYSTEM_VERSION=N` required; anti-rollback enforced | Defaults to `1`; override with `VIOLET_SYSTEM_VERSION=N` when testing OTA |

### Why this separation matters

- **Only official releases can ping every phone:** Because `image/keys/release-root.pub.pem` contains only the public key, anyone can clone the repository and verify or build everything, while only Immortal Protocols can sign a Key ID 1 OTA bundle accepted by production Violets.
- **Easy round-trip for builders:** A production phone (`VIOLET_RELEASE=1`) never accepts developer-signed packages, while a local dev build (`VIOLET_RELEASE=0`) trusts your local Key ID 2 *and* the Release Root Key ID 1 — so you can iterate freely locally and still jump straight back to an official OTA release whenever you want.

---

## A/B Slots, Rollback Protection, and Testing Your Own OTAs

Dedicated Fogona handsets run VioletOS across two boot slots (`boot_a` and `boot_b`):

- **Atomic A/B updates:** **Settings › Updates** streams the signed `.vota` bundle over HTTPS (Wi-Fi or cellular LTE) into the **inactive** boot slot, verifies the `VOT1` signature and read-back SHA-256 in the supervisor, and only then switches the active boot slot (`A ↔ B`).
- **Trial boot & automatic rollback:** On first boot of a newly staged slot, the supervisor waits for the system to settle before marking the slot healthy (`mark_result = 0x2`). Until then every start spends one of the slot's six tries, and once they are gone the bootloader starts the known-good slot. OTA staging is refused while a slot is still on trial.
- **Default OTA feed URL:** `targets/moto-g-play-2024/build.py` bakes `https://downloads.tellviolet.com/os/fogona/feed.json` into `VIOLET_UPDATE_URL` by default.
  - To test your own local OTA server or staging bucket, override `VIOLET_UPDATE_URL=https://.../feed.json` and bump `VIOLET_SYSTEM_VERSION` (e.g. `1` → `2`) while keeping the same `build/sel4/<target>/package-keys.json`, then package with `tools/ota_bundle.py` and `tools/ota_feed.py`.
  - To omit the update server entirely in an offline dev build, pass `VIOLET_UPDATE_URL=""`.

### What goes back by itself (Moto G Play 2024)

The bootloader counts starts, so going back needs the phone to restart each time the new system fails. The phone does that by itself when, before the slot is marked:

- the loader, the kernel or the supervisor stops, or the phone freezes: it restarts within 30 seconds;
- the kernel halts, or the components keep crashing: it restarts at once, or after 20 seconds;
- the system runs but Storage never starts to serve, or the Open Runtime, which runs Home and every app, crashes for good: it restarts after 15 minutes. A first start that is only slow has that long.
- the slot cannot be marked because Storage cannot open or write the disk: it restarts after 15 minutes too.

With six tries, a system that freezes at once is gone after a few minutes, and one that only waits for something after about an hour and a half.

It does **not** go back by itself when:

- the system got through its first 20 seconds and was installed, not only [tried](#try-it-first): it is marked then, and the timer that restarts the phone is off. A later freeze needs the power button, and a Home, touch or Wi-Fi that does not work needs **Settings > Updates** or the cable;
- neither the loader nor Storage can read the slot tables: the phone cannot tell that this is a trial, so it has no time limit;
- the other slot does not hold a system that starts.

A slot that is already marked is never restarted by a time limit, however long its start takes. Only a true freeze during the start restarts it. The same goes for an image started with `fastboot boot`: if it freezes, the phone returns to the installed system. The details are in the [board guide](../targets/moto-g-play-2024/README.md#going-back-by-itself).

---

## Submitting PRs & Returning to Official OTAs

1. **Upstream your changes:** Open a pull request against `Immortal-Protocols/VioletOS` just like any standard open-source repo. Once merged and included in the next signed `VIOLET_RELEASE=1` release, every production Violet receives your improvement over the air.
2. **Return a dev phone to official production OTAs:**
   - **Fastest (if your other slot still holds the Release image):** Switch active slot in Fastboot (`fastboot set_active a` or `b`) and reboot.
   - **Otherwise:** Flash an official signed Release `boot.img` over USB (`fastboot flash boot_a <release-boot.img>`). Your `/data`, apps, and pairings stay intact, and your handset is immediately back on Key ID 1 official OTAs.

---

## "What's new" Release Notes (LLM-Generated)

Before cutting a production OS OTA release (`tools/publish_ota.py`), generate the phone's one-time **"What's new"** screen notes using a two-pass LLM workflow:

```bash
python3 tools/whats_new.py generate --version <N> --date "10 December"
python3 tools/whats_new.py validate image/whats-new/v<N>.json
```

1. **Pass 1 (Draft):** `tools/whats_new.py` gathers commits since the previous `os-v*` git tag and invokes the local LLM CLI (`codex` or `claude`) to draft up to 6 owner-facing phone features for each phone (plain sentence case, <= 75 chars, about 66 where a phone gets 5 or 6, valid Studio marker picture).
2. **Pass 2 (Fact-check):** A second LLM pass checks every line against the codebase (feature exists, reachable on that handset, exact UI labels) and writes `image/whats-new/v<N>.json`.
3. **Pack & graceful fallback:** `tools/build_initfs.py` automatically packs `image/whats-new/v<VIOLET_SYSTEM_VERSION>.json` into `/etc/whats-new.json` inside the signed image. A handset's build packs only its own board's features and drops `phones` (the phone cannot tell which handset it is); QEMU gets the file whole. If notes are missing for a version, the build still succeeds cleanly and Home simply skips the screen.
4. **Tagging:** After a publish has succeeded, `tools/publish_ota.py --publish` tags the commit the image was built from (the image records it in `/etc/violet-commit` since v17; it need not be the checkout's `HEAD`) and pushes the tag to `origin`. Production is `os-v<N>` and RC is `os-rc-v<N>`, so an RC is never taken for the previous release in pass 1; other boards put the board first (`os-moto-v<N>`, `os-moto-rc-v<N>`). The `test` channel and dry-runs are not tagged; a dry-run prints the tag a publish would make. Tagging never stops or fails a publish. If the script prints a `RELEASE NOT TAGGED` line, the release is out but has no tag: the line says why (an older image that records no commit, a commit this checkout does not have, `origin` unreachable or refusing the push) and gives the command to run to tag it by hand. A tag that already names another commit is never moved, and the line names both commits. A tag names one commit, so an RC respun from a later commit needs a new version number, and with it gets its own tag.
