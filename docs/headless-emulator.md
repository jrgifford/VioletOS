# Headless VioletOS for coding agents

Run the real AArch64 VioletOS guest with no desktop, SDL, Mac companion, or agent-specific plugin. The standalone runner uses QEMU TCG on Linux and macOS. The Linux smoke test used Ubuntu 24.04 x86-64 and QEMU 8.2.2.

## Build on Ubuntu 24.04 x86-64

If you already have `qemu64.bin`, `qemu64.json` and `initfs.cpio` from a `make qemu-image` build, skip the build and pass their directory to `headless --image DIR`. To run such an image you need only Python 3.10+ and `qemu-system-aarch64` (Ubuntu's `qemu-system-arm` package).

```sh
sudo apt-get install build-essential ca-certificates cmake curl device-tree-compiler \
  git libxml2-utils ninja-build python3-venv qemu-system-arm unzip
rustup toolchain install 1.91.1 --profile minimal \
  --target aarch64-unknown-none --target aarch64-unknown-linux-musl
rustup override set 1.91.1
# Install Android NDK 28.2.13676358 (r28c) and point this at its unpacked directory.
export ANDROID_NDK_HOME="$HOME/android-ndk-r28c"
make qemu-image
```

For a faster first build that keeps Home and Settings, use the `VIOLET_OPEN_SKIP` list in the [macOS CI job](../.github/workflows/ci.yml), along with `CARGO_PROFILE_RELEASE_LTO=false` and `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`. The same headless runner works on a Mac with the [usual build prerequisites](../README.md#prerequisites).

## Boot, observe, and interact

From the repository root, start the session in one terminal or as a managed background process:

```sh
python3 tools/violet_emu.py headless
```

The first stdout line is JSON containing `socketPath` and `guestPid`. Keep the process running, and pass that socket explicitly from a second shell (or from the script managing the process):

```sh
sock=/tmp/violet-REPLACE-ME/control.sock  # use socketPath from the startup JSON
ctl() { python3 tools/violet_emu.py ctl --socket "$sock" "$@"; }
ctl wait --timeout 90                    # Home in the foreground, with a frame available
ctl screenshot artifacts/home.png
# Read home.png to locate the Settings tile. Substitute its center in guest pixels:
ctl tap X Y
ctl wait --app settings --timeout 30
ctl logs runtime --tail 30
ctl screenshot artifacts/settings.png
ctl stop
```

Screenshots and touches use the same **720 × 1600** pixels, with `(0, 0)` at the top left. Tile positions vary with the image and app list. `wait` observes the foreground app, not the end of animations or page load; for a screenshot of settled Settings, check runtime logs for `settings: root shown` before capturing. `status` reports the active app under `shm.fgApp` and the framebuffer sequence as `frameSeq`. `capabilities` lists the supported routes. Log sources are `runtime` (the guest's recent log ring), `serial` (guest console), and `qemu` (QEMU diagnostics).

Each launch starts with fresh disks and a private Unix socket in a temporary directory. There is no host network relay or NIC uplink. The runner owns the guest: `ctl stop`, Ctrl-C, or SIGTERM stops QEMU and removes the socket and temporary files. Save screenshots and any logs you need before stopping. For scripts, wait for the launcher process to exit after requesting `stop`. If your `TMPDIR` makes the socket path too long, launch with `TMPDIR=/tmp`.

The same `ctl` client still works against the Mac companion's own socket. The standalone backend does not provide the companion's app installation, hot-swap, PhoneLink, or desktop UI features.
