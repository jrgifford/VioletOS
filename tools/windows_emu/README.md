# Windows emulator

The standalone Windows host belongs in this directory. It boots the VioletOS AArch64 guest using QEMU and the released emulator bundle, independently of any companion app.

- Accept explicit `--bundle` and `--qemu` paths for offline use. Downloads are optional preparation, separate from launching the guest.
- Bind QEMU control endpoints to loopback. Access only the QEMU child process created by the launcher; bound every GuestRAM access to the declared guest RAM and every memory window to its assigned range.
- Reuse the shared network relay and install mailbox through slice-addressable memory windows. Read slot headers live and use bounded slice writes, including at ring wraparound. Existing mmap callers work on macOS and Linux.
- Platform-specific tests self-skip before importing Windows APIs on other hosts. Keep shared protocol tests cross-platform.
- Use the Studio visual defaults for a fresh emulator state and preserve subsequent user preferences.
