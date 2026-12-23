# Moto G Play 2024

VioletOS officially supports the unlocked Motorola XT2413-2 (`fogona`, RETUS). Dedicated installs boot AArch64 seL4 directly from slot A (or run VioletOS across both slots A and B once slot B’s bootloader firmware is populated) with no stock Android; optional bring-up dual-boot keeps stock Android on slot A and boots VioletOS from slot B. The display uses the bootloader’s 720 × 1600 scanout, Touch drives the Chipone ICNL9916C over QUP SPI, and Power reads the PM6125 power button and RT9426A fuel gauge. The daily Audio service drives the two physical speakers and reads the volume rocker. Camera uses a RAM fixture.

The image includes AArch64 CPython 3.12 at `/bin/python3`, its compact
standard library, and the Violet Python UI module. Install the host build
dependency with `brew install python@3.12`. The first image build cross-compiles
the interpreter. When updating an older checkout, build once without
`--skip-initfs` to replace the cached app image.


Settings can scan for Wi-Fi and reconnect to a saved WPA2-Personal network. A VioletOS-only first install uses `violetdata` and the physical `userdata` partition together, with 10 GB for installed apps and the remainder for encrypted files and saved Wi-Fi. The smaller dual-boot layout keeps all three on `violetdata`. See [Storage](#storage). See the [migration procedure and handset verification](storage-migration.md) and [port rebase notes](../../docs/fogona-rebase.md).

## Scanout and the beam

The panel reads the one bootloader framebuffer (0x5c000000) in video mode: the stock device tree's fogona panels are 720 × 1600 at 60 Hz with a dynamic 90 Hz made by the vertical front porch (icnl9916c: 2904 lines a frame, rows on lines 36..1636; nt36528 2851; ili9883c 2994), so rows 0..1599 take about 9.2 ms and the blanking about 7.5 ms. Display maps it cached (`FOGONA_CACHED_SCANOUT`), cleans and invalidates every row it writes, and drops what its cache may hold of rows after each GPU copy into scanout ([scanout_cache.rs](scanout_cache.rs)); it was Device memory, about 230 MB/s for the processor's writes. The supervisor maps the display engine's DSI timing engine (MDSS INTF_1, 0x05e6b800: `qcom,sde-intf-off` and dsi_ctrl0's `mdp_intf_base`) read-only into the Open Runtime (0x09804000) and Display (0x09824000) and, if the bootloader left its counters off and the timing registers describe this panel, turns them on (`FRAME_LINE_COUNT_EN`, the one write; the USB status report's `intf_state`). [intf_beam.rs](intf_beam.rs) believes the line counter only after a 4 ms burst of reads and three later reads agree with the registers' lines a frame; the Open Runtime then holds a present whose rows contain the beam (runtime/open/scanout.rs) and logs `scanout: beam on: …`, or `scanout: beam refused: …` and presents as before. The engine starts fetching a frame before its row 0 is sent, at the sync pulse's start or, with programmable fetch (`PROG_FETCH_START`), earlier in the front porch: the rule counts its margins from there (`fetch_row`; the log's "from N lines before row 0"), so a copy begun late in the blanking has written the top rows before they are read. With the beam on, the runtime cleans a frame's rows to memory before it reads the beam and tells Display (SCREEN_SHOW data[1]) only when every row of the surface is in memory ([surface_clean.rs](surface_clean.rs)): Display keeps that word for the surface and may copy any of its rows with the GPU later. `VIOLET_FOGONA_BEAM=0` and `VIOLET_FOGONA_CACHED_SCANOUT=0` build without either. Host tests: `rustc --edition=2021 --test -O targets/moto-g-play-2024/test_intf_beam.rs -o build/tests/intf_beam && build/tests/intf_beam` (with `--ignored --nocapture` for the costs on the Mac).

## Factory ZIP and extracted firmware

The supported Moto G Play 2024 uses the **XT2413-2, fogona, RETUS** Android 14 factory build **U1TFS34.100-35-14-1-21**. The touch and radio extractors check files from this exact release. The ZIP and extracted binaries live under the ignored `build/moto-fogona/` directory.

**On the bring-up Mac**, look in the primary VioletOS checkout first. A linked Git worktree has its own `build/` directory. From the root of either checkout, these commands locate the shared cache and verify the ZIP used for handset testing.

```sh
fw_cache="$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")/build/moto-fogona"
zip_name=XT2413-2_FOGONA_RETUS_14_U1TFS34.100-35-14-1-21_subsidy-DEFAULT_regulatory-DEFAULT_cid50_CFC.xml.zip
factory_zip="$fw_cache/stock-firmware/$zip_name"
digest=4526020e38b50bf4d4916c290b28fd38518c57c25cfe6d52ee28c1cedfc5d99f
printf '%s  %s\n' "$digest" "$factory_zip" | shasum -a 256 -c -
```

**On a fresh machine**, download the exact filename above from the [lolinet RETUS firmware mirror](https://mirrors.lolinet.com/firmware/lenomola/2024/fogona/official/RETUS/). With the variables above set, run the following if the ZIP is missing. The download is 4,752,464,682 bytes.

```sh
mkdir -p "$fw_cache/stock-firmware"
curl -fL --retry 3 -C - -o "$factory_zip.part" \
  "https://mirrors.lolinet.com/firmware/lenomola/2024/fogona/official/RETUS/$zip_name" &&
  printf '%s  %s\n' "$digest" "$factory_zip.part" | shasum -a 256 -c - &&
  mv "$factory_zip.part" "$factory_zip"
```

| Daily build input | Location relative to `$fw_cache` |
| --- | --- |
| Chipone touch firmware | `touch-ref/fw/chipone_firmware.bin` |
| WLAN firmware including the retail EFS seed | `wlan-firmware-efs.tar` |
| Audio DSP firmware | `audio-dsp.tar` (generate below if missing) |
| Speaker amplifier profile | `service-ref/vendor-files/firmware/aw882xx_acf.bin` |
| Speaker calibration | `service-ref/vendor-files/etc/acdbdata/bengal_idp/IDP_acdb_cal.acdb` |

After the shared build prerequisites below, run the extractors for any missing inputs. Touch, WLAN and audio use the primary checkout's shared cache. The builder requires the verified Chipone firmware and checks that the kernel contains it. The OTA signer checks the kernel again.

Before release, boot the exact candidate on a handset. Verify the controller reports a valid firmware ID and revision. Have a person swipe Home and tap an app on the glass. Confirm the screen responds, hardware press and release register, and touch errors stay at zero. USB-injected taps bypass the controller and cannot pass this check.

```sh
py=build/sel4/venv/bin/python
board=targets/moto-g-play-2024
"$py" -m pip install lz4 dissect.extfs
"$py" "$board/extract_touch.py" "$factory_zip"
"$py" "$board/extract_wlan.py" "$factory_zip" --out "$fw_cache/wlan-firmware-efs.tar"
"$py" "$board/extract_wlan.py" "$factory_zip" --audio-dsp --out "$fw_cache/audio-dsp.tar"
python3 "$board/extract_speaker.py" "$factory_zip"   # needs brew install erofs-utils
```

The two speaker files come from the factory `vendor_a` partition. `extract_speaker.py` expands the ZIP's `super.img_sparsechunk.N` files, reads `vendor_a` from the dynamic-partition metadata and unpacks it with `fsck.erofs`, so Android's `simg2img` and `lpunpack` are not needed. It writes into `$fw_cache/service-ref/vendor-files`. The daily builder checks the digests of both files.

## Reproduce the image

For the daily image, prepare the [factory firmware](#factory-zip-and-extracted-firmware) and run `python3 targets/moto-g-play-2024/build.py`. With no firmware arguments it builds the [daily Music and Wi-Fi image](#daily-music-playback-with-wi-fi), reading the Wi-Fi and audio DSP firmware and both speaker files from the shared cache, and stops with the extraction command for any that are missing. A Wi-Fi image cannot leave the audio DSP out: the microphone, speakers and headphones all run on it, and an image without it boots normally but sends Violet silence. The default timeout of zero keeps the system running.

From the repository root, follow the AArch64 prerequisites and run
`make qemu-image` once for the shared build dependencies. The test panel needs
`chipone_firmware.bin` from the vendor partition. The following commands
recover it from a local Motorola XT2413-2 RETUS factory ZIP, build the bare
display and touch image for `U1TFS34.100-35-14-1-21` (no Wi-Fi or audio), and
check it against the bytes used on the handset.

```sh
build/sel4/venv/bin/python -m pip install lz4
build/sel4/venv/bin/python targets/moto-g-play-2024/extract_touch.py /path/to/factory.zip
python3 targets/moto-g-play-2024/build.py --no-radio --timeout-sec 60
```

An already extracted copy can go in
`build/moto-fogona/touch-ref/fw/chipone_firmware.bin`. The tested file is
81,076 bytes with SHA-256
`ef7e85b58e73bad39121bb346ea268274a4ebbe9550d30c2cb8fe7dc802e8c2f`.

For a temporary trial on a handset with a known bootable fallback, check for
`product: fogona` with `fastboot getvar product`, then run
`fastboot boot build/sel4/fogona/boot.img`. The timed build requests a reset
after the trial. Build the host reader with libusb installed.

```sh
cc -O2 targets/moto-g-play-2024/fogona_host.c $(pkg-config --cflags --libs libusb-1.0) -o build/sel4/fogona/fogona-host
build/sel4/fogona/fogona-host log
build/sel4/fogona/fogona-host status
```

`log`, and `status` in full, need [USB access](#usb-access) on the phone; so do the
Wi-Fi counters below. When an image does not reach Home, where that is turned on,
build it as a [test image](#usb-access) to read its log and faults.

For Wi-Fi trials, use `fogona-host wifi-health`. It requests only the radio
stage, last AP disconnect reason, modem state change count, packet counters, per-boot totals for each event type, and
the last 16 Wi-Fi events. Totals continue accumulating after older events
leave the ring. Each record carries the time in milliseconds since
boot and an event code in the high 32 bits of `wifi_event_code_detail`.
Codes 1–9 indicate scan completion, scan failure, AP disconnect or kickout,
station-stop timeout, group-key reply sent, authentication failure, DHCP
success, DHCP failure and modem transport loss, respectively. The low word
carries the firmware scan reason or the AP disconnect reason where available.
For modem transport loss, detail 1 means the active channel closed, 2 means the
transport stopped at an unsupported control command, and 3 means a rejected
record length. Older builds use 0 for an unspecified cause. Waiting for credits
or more data produces no transport-loss event.
Channel and signal come from the same connected sample as Settings. The USB signal is the magnitude of the negative dBm estimate (zero means unknown). Both fields clear on disconnect. The packet fields count beacon observations, submitted transmissions, busy submissions, unacknowledged completions, delivered receive packets and full receive queues. The TX slot field is a bitmap of outstanding transmissions. Association refusals, EAPOL first messages, successful handshakes, rejected or timed-out handshakes, key-install failures, AP disconnects and firmware kickouts have separate totals. The keepalive capability field is 0 until firmware reports its services, 1 when the service is absent and 2 when present. Submissions count keepalive commands accepted by the host transport. The interval is the requested period in seconds for the current connection and clears on teardown or transport loss. Observing an over-the-air keepalive requires separate verification.

`wifi_rekeys` (app field `rekeys`) counts post-authorization group-key replies submitted to the local transport, including repeated replies. `wifi_gtk_install_seen` (app field `gtk_install_seen`) becomes 1 when firmware confirms a group-key install submitted on an already-authorized link. The completion identifies the interface, peer, group flag and key index, but carries no request ID. Radio therefore considers only the first group submission for each index since initialization, including index use during the initial handshake. It discards pending observations on teardown or transport loss and retires reused indices. A zero means there is no conclusive observation. A transition to 1 dates one observation to the sampling interval. The value stays set across reconnects until Radio restarts. Access-point acceptance requires separate evidence.

`wifi_rx_wpa2_ccmp_confirmed` and `wifi_rx_wpa2_unclassified` count ordinary WPA2 data deliveries queued for the network stack. They saturate at the maximum unsigned 32-bit value. The confirmed total requires a completed native Wi-Fi descriptor for a single MSDU, with the original Protected bit, CCMP cipher and clear receive error flags. Other deliveries on the authorized WPA2 link, including ambiguous aggregates and fragments, enter the unclassified total. Open links and EAPOL are excluded. `wifi_rx_wpa2_rejected` counts otherwise eligible ordinary data withheld before enqueue when that same complete descriptor positively identifies a protection failure. This includes a clear original frame corroborated by a no-cipher or encryption-required report, and a protected frame using another documented cipher. Contradictory or reserved metadata remains unclassified and follows the usual receive path. Earlier transport, decryption and FCS drops occur before this counter. The inputs are the WCN3990 [HTT ring offsets and descriptor layout](https://codebrowser.dev/linux/linux/drivers/net/wireless/ath/ath10k/htt.h.html#244), [status fields](https://codebrowser.dev/linux/linux/drivers/net/wireless/ath/ath10k/rx_desc.h.html#257) and [Linux first/last MSDU handling](https://codebrowser.dev/linux/linux/drivers/net/wireless/ath/ath10k/htt_rx.c.html#1963).

For the latest successful scan, `wifi_scan_time_valid` indicates that Radio observed both WMI STARTED and COMPLETED. `wifi_scan_ms` measures the elapsed time between those notifications. `wifi_scan_visit_samples` counts foreign-channel entries paired with an exit or return-to-BSS notification, and `wifi_scan_visit_max_ms` gives the longest such interval. Radio timestamps event receipt. A zero sample count means no complete visit was observed. Durations and visit counts saturate at 65,535. `wifi_scan_results` is the number of access-point entries in Radio's scan table at successful completion (0–64). Multiple radios with the same network name may appear as one row in Settings. When all 64 entries are occupied, a connected scan keeps the currently associated radio if the scan observes it. Stronger observations can replace the weakest other entry, even when many radios share the same network name. Joining still requires an eligible entry in the current results.

The passive scan requests 120 ms per channel when the station is associated and authorized, and 150 ms during discovery and recovery. Both requests cover the same 36 channels.

For an idle soak, connect in Settings and supply the verified USB location and duration. Run this from the repository root with `fogona-host` on PATH (or pass `--host` with its path).

```sh
python3 targets/moto-g-play-2024/wifi_soak.py --location "$FOGONA_LOCATION" --seconds 3600 --interval 30
```

The observer reads only `wifi-health` and prints one JSON summary of changes since the first sample. `group_reply_submissions` counts submitted replies. The optional sticky `wifi_gtk_install_seen` flag records a firmware-confirmed group install on a previously unused group index after authorization. Only a 0-to-1 transition between continuous samples of the same connected lease dates a confirmation. An initial 1 is historical. A missing or unchanged flag leaves later rotations unverified. Keepalive submissions count firmware configuration requests. RX/TX progress indicates Radio activity; application RTT and packet delivery need a separate traffic test.

Exit 0 indicates sampled stability, 1 an observed failure, 2 incomplete evidence, and 4 that the phone refused at the start (turn on USB access). On a phone with a passcode, keep it unlocked for the whole soak: a read refused later is counted as `usb_access_refused`. Stage 6 and an existing DHCP success are required. Missing reads, gaps over two intervals, counter decreases and a new lease interrupt continuity. An entirely idle trace with no advancing data or rekey counters cannot establish fresh activity. The USB page has no boot identifier; a reset that recreates every sampled counter between polls is undetectable.

The regular `status` command also reads application logs.

## On-device checkpoints

| Revision | What was observed |
| --- | --- |
| `ebbb740`, 30-second boot | USB returned the loader and kernel logs. The loader read chip ID `0x99c162`, firmware ID `0x9959`, version `0x0107` and coordinate maxima 719 × 1599. The runtime started Home. |
| `1d79499`, 60-second boot | The operator confirmed live finger input. An idle status sample also recorded failed reads. The saved logs do not pair a physical press and release with an app transition. |
| `905d648`, latest driver | Reads coordinates while the interrupt line is low and uses the status command when polling. The image built and was written to `boot_b`. This driver revision still needs its own physical tap test. |

## Storage

The [storage migration procedure](storage-migration.md) converts the bring-up volume to encrypted VioletFS while preserving files, saved Wi-Fi and installed app bytes.

The test phone has a 500 MiB logical partition named `violetdata`. On the
first temporary boot with UFS enabled, the Open Runtime mounted `/data` with
status 0 and reported 131,068 KiB free for installed apps. A Home test
program wrote and synced 9,049 bytes. The phone rebooted through stock
Android. A second temporary VioletOS image reopened the file, compared
every byte and removed the test file. UFS LUN 4 uses
4 KiB native blocks. Storage finds `super` in its GPT, validates Android’s
logical partition metadata, then translates reads and writes through the
live extent list. On this handset the allocation occupies five extents.
The first MiB holds checkpoints and private files, the next 128 MiB holds
installed apps, and VioletFS uses the remaining 371 MiB for `/data`.

**Faster storage (November 30, 2026, temporary boot on ZY22N3S4JG).** Runs of whole 4 KiB blocks now go to UFS as one READ(10)/WRITE(10) of up to 64 KiB through an uncached buffer at 0xc5100000 (Storage's 0x0a010000), checked against the logical partition's extents sector by sector; only the sectors around them still use the one-block path, and a whole block is written without being read first ([ufs.rs](ufs.rs), [storage.rs](storage.rs)). The loader leaves ID_AA64ISAR0_EL1 at +0x200 of the root key page, so XTS uses the AES instructions ([encryption at rest](../../docs/encryption-at-rest.md)). USB status shows Storage's runs as `disk_rd_sect`, `disk_rd_ms`, `disk_wr_sect` and `disk_wr_ms`. On the handset Storage read 7,213 KiB in 180 ms (40 MB/s), `/data` and the sealed app directory opened unchanged, and the installed apps loaded in 1.93 s against 3.34 s for the same build with the old per-sector path and the bitsliced cipher.

Provisioning on a different handset changes Android’s dynamic partition
metadata. Inspect both slot layouts with Android’s `lpdump --slot=0` and
`lpdump --slot=1`, check for sufficient free space and a successful Android
slot A, then enter userspace fastboot with `adb reboot fastboot`. On the
tested device, `fastboot getvar is-userspace` returned `yes` and
`fastboot getvar snapshot-update-status` returned `none`. With the volume
absent and the handset owner’s approval, the following command allocated it.

```sh
./violet-moto storage --serial "$serial"
./violet-moto storage --serial "$serial" --apply
fastboot -s "$serial" getvar partition-size:violetdata
fastboot -s "$serial" reboot
```

The expected size is `0x1f400000`. Check the resulting extents in Android
before the first VioletOS boot. A future Android OTA or factory restore may
reclaim this space. Host integration tests exercise fragmented allocations,
conflicting slot maps, missing backup metadata and damaged checksums.

### VioletOS-only first install on a 64 GB G Play

Start with [guided setup](../../docs/fogona-factory-and-repair.md#new-dedicated-units)
using `./violet-moto setup` before changing storage. Run its `check-volume` step
after logical allocation and before any userdata claim. Verify both firmware sets and handle any blank B firmware
while Android A is still available. Stock on the June 2025 `U1TF34.100-35-14` build uses the same
command with `--avbtool` and [its own steps](../../docs/fogona-factory-and-repair.md#unused-stock-on-the-june-2025-build).
On an existing Violet, use the read-only audit
first and preserve its storage.

Use this layout before the first VioletOS boot on a phone whose owner has
authorized erasing Android user data. Create and verify the 500 MiB
`violetdata` allocation above. Its first MiB holds private records. The
installed-app store spans the next 499 MiB and the first part of physical
`userdata` after its 4 KiB ownership marker. The store totals 10,000,003,072
bytes (10 GB rounded up to a UFS block). Encrypted VioletFS uses every
remaining block of `userdata`. The driver checks the GPT name, bounds and
overlaps, the marker, and a minimum of 50,000,000,000 bytes after the marker.
An image upgrade honors the original v1 marker (499 MiB for apps) and
the original dual-boot layout. A marker change alone cannot move a mounted filesystem. To repartition a
previous VioletOS install, first export wanted files. With the owner's
approval to erase all VioletOS files, apps, and settings, use stock
fastbootd to erase `violetdata` and `userdata` before writing the v2 marker.
Keep the existing logical partition allocation.

On the tested 64 GB RETUS partition geometry, the v2 split leaves
45,495,857,152 bytes for encrypted `/data` before filesystem overhead.
The app store supports 31 entries and bundles up to 512 MiB apiece.

On the unlocked XT2413-2, verify the serial, `product: fogona`, a successful
Android A and the sizes of both partitions. From **userspace Fastboot**
(`fastboot getvar is-userspace` returns `yes`), also verify
`snapshot-update-status: none`. Set `serial` to the handset ID printed by
`fastboot devices`. Use the same approved signed release throughout setup.

```sh
fastboot -s "$serial" getvar partition-size:userdata
fastboot -s "$serial" getvar partition-size:violetdata
```

**This next step destroys Android user data.** Only proceed after guided
`check-volume`, the checks above and explicit owner approval for this new
handset. Stop immediately on any error. Never issue this command on a
previously used Violet.

```sh
python3 -c 'from pathlib import Path; Path("build/fogona-userdata-claim.img").write_bytes(b"VioletOS XT2413-2 userdata v2\n".ljust(4096, b"\0"))'
fastboot -s "$serial" flash userdata build/fogona-userdata-claim.img
fastboot -s "$serial" reboot bootloader
```

**Stop in bootloader Fastboot.** Resume the same
[guided setup](../../docs/fogona-factory-and-repair.md#new-dedicated-units)
at `--step trial` to test the verified signed image.

Writing the marker destroys Android user data. Keep the handset in Fastboot
or VioletOS afterward. Stock Android and factory recovery can reformat
`userdata`, destroying VioletOS files. An older VioletOS image or the legacy
500 MiB backup tool cannot back up the large volume. Export files from the
running large-volume system before returning to Android.

Verify Home, a successful `/data` mount, touch, saved Wi-Fi and the app store.
Return to bootloader Fastboot on the identified phone. Follow the
[dedicated installation and signed handoff checks](../../docs/fogona-factory-and-repair.md#new-dedicated-units).
If Motorola refuses B, keep the proven A fallback and quarantine the handset.
Do not repeat activation or ship a phone with a single working slot.

On a 64 GB RETUS handset running factory build `-14`, Fastboot reported
54,972,624,896 bytes of physical userdata. With the earlier v1 marker, the trial boot created the
encrypted volume, mounted it with status 0, and showed Home. That layout
offered 54,972,620,800 bytes (51.20 GiB) to the data volume before filesystem
overhead, plus 510,972 KiB initially free in the installed-app store.
On that handset the installed A image reopened the volume and one saved
file, displayed Home, and reported `mark_result 0x2`. Bootloader Fastboot
then confirmed `current-slot: a` and `slot-successful:a: yes`.
The physical capacity is shared under the normal VioletFS quotas. The current file bridge
caches app files in RAM, which limits the working set apps can open.

## Power and Wi-Fi

Power reads the PM6125 PON real-time key status on the application
processor’s SPMI observer channel (APID 0x8e). The Open Runtime handles
short presses and the long-press power menu. A handset trial
logged `screen off` and `screen on` from two physical button presses and
returned to the foreground. Power reads the RT9426A on GENI I²C SE2 at
address `0x55`. It checks chip ID `0x426a`, then returns percentage and cell
voltage to Runtime. Settings → Power and About use the percentage. The
`battery_sample` USB field packs percentage into the high 16 bits and
millivolts into the low 16 bits. All ones indicates a failed sample. On
the RETUS handset Power reported 93% and 4,357 mV.

Settings → Power → Power off asks Power to configure the PM6125 Gen2
PS_HOLD action and deassert PS_HOLD using the same SCM function and MMIO
fallback as the RETUS factory driver. With USB attached, the handset
disappeared and returned to VioletOS Home. In a separate unplugged test, the
operator confirmed shutdown and powered the handset back on.

The radio service inspects the Qualcomm SMEM partition table for the
application processor’s shared region with modem host 1. It reports Wi-Fi
offline. The optional modem bring-up image stages the signed Khaje modem
firmware in RAM, calls Qualcomm PAS for authentication and startup, and
tries a GLINK version exchange and opens `IPCRTR` through the AP/modem SMEM
partition. In a temporary Moto boot, PAS accepted the 29 segments, GLINK
opened `IPCRTR`, and QRTR returned service advertisements `0x2b` and
`0x42`. Home and `/data` started after the probe. The WLAN firmware service
`0x45` did not appear during the probe. The stock Android log identifies
the next dependency. After opening the
`IPCRTR` GLINK channel, Android serves modem storage over QRTR and
discovers WLFW in `msm/modem/wlan_pd`. It supplies `bdwlan_fogona_epa.bin`, and brings up the
ICNSS copy engines at `0x0c800000` (SMMU stream ID `0x1a0`). The RETUS
`-21` factory radio bundle contains `NON-HLOS.bin`, an Android sparse ext4
image. Its `/image` directory contains the 9,100-byte modem metadata, split
modem segments, `wlanmdsp.mbn`, board data and `regdb.bin`. The modem’s
loadable segments fit the device tree’s 105 MiB reservation starting at
`0x4ab00000`. The WLAN board file is 26,328 bytes with SHA-256
`411677bd19a34eb9baba36ee5a70ac4b2192cad422defeb912bfae5422c87b8d`.
A Wi-Fi acceptance run needs a real scan, association, DHCP lease and packet
exchange. [Linux GLINK over SMEM](https://github.com/torvalds/linux/blob/v6.12/drivers/rpmsg/qcom_glink_smem.c)
and [ath10k SNOC](https://github.com/torvalds/linux/blob/v6.12/drivers/net/wireless/ath/ath10k/snoc.c)
describe the transports. The [AuPad SM6225 port](https://github.com/sleeply4cat/aupad-linux/blob/main/docs/PORT.md#remoteprocs-2026-10-30)
also records its modem storage and process-domain prerequisites on Khaje.
The Moto’s stock Android log shows reads of `modem_fs1` and `modem_fs2`
before the WLAN process domain comes up.

In later temporary handset probes, matching Android's AP, modem and NAV memory
permissions let the modem read both EFS headers and request the factory seed.
The probe served the seed, granted the 5 MiB MEMSHARE allocation, answered
process-domain lookups and transferred all 3,820,116 bytes of `wlanmdsp.mbn`
over QRTR TFTP. The modem reported the WLAN domain up and advertised WLFW
service `0x45`. It accepted `regdb.bin` and `bdwlan_fogona_epa.bin`,
reported firmware ready, and accepted the copy-engine configuration and
normal operating mode. Vote for the four stock WLAN rails over RPM GLINK
before WLFW initialization and wait for the mode acknowledgement before
accessing the copy engines. A register read before that acknowledgement
froze the handset. A separate AP watchdog test recovered to slot A.

An isolated SMMU mapping for streams `0x1a0` and `0x1a1` allowed the
copy engines to deliver HTC ready, acknowledge the WMI control endpoint,
and deliver the WMI service-ready and extended service-ready events. The
mapping needs unprivileged read/write permission for the radio's DMA
requests. The stock SMMU reports nonsecure address translation queries
unavailable, so use copy-engine traffic and context fault registers to verify
the mapping. WMI INIT sent through CE3 returned WMI READY with status zero
on CE2. A subsequent probe connected the HTT endpoint and received its
version response. The firmware completed a passive sweep of 20 channels
across 2.4 GHz and non-DFS 5 GHz, and returned channel clear counters. The
probe received no beacon frames, while stock Android found networks on
both bands. A firmware-managed extended scan also completed and its
result cache contained zero access points. Access-point discovery still
needs working RF reception. The corrected factory copy-engine table uses
CE5 for outbound IPA service `0x500` and has no CE5 receive ring. Applying
that configuration preserved WMI and HTT traffic and left the scan cache
empty.

A read-only UFS probe copied `modemst1`, `modemst2` and `fsc` into private
RAM before starting the modem. The probe validated the GPT and restored
the inherited transfer queue. During the trial, RMTFS writes went to the
RAM copies. The handset completed a 20-channel passive scan and a separate
2.4 GHz active scan with zero beacons or probe responses reported. The
successful slot A Android boot saw access points on both bands. An earlier
attempt to take the UFS snapshot after PAS startup hit the AP watchdog and
returned to slot A.

The factory Android log shows that `cnss-daemon` sends `regdb.bin` and
`bdwlan_fogona_epa.bin`. The probe gave the daemon and kernel separate QRTR
ports, subscribed the daemon to calibration indications and sent both
typed files and an empty calibration report. WLFW accepted the requests
and announced firmware ready to both ports. It issued no calibration file
request, and the subsequent passive scan still reported zero beacons. A
port on a different board with the same Qualcomm WLAN chip ID, `0x150`,
reports passive scan results. Its handshake was a reference for the Fogona
probe. [Redmi Sapphire port](https://github.com/nosqd/ios-sapphire/tree/sapphire#what-works-on-sapphire)

WMI INIT using the firmware's advertised ABI (`0x01000000`, `0x432`)
returned status zero. The firmware still delivered no beacons during a
full passive sweep. Its physical device stats returned a nonzero RX
counter. Decoded 802.11 reception still needs verification.

A fixed-channel receive test reached WMI monitor start status zero at
2457 MHz, where stock Android saw two access points. The first capture
yielded zero completed HTT buffers. After configuring the HTT fragment
descriptor bank, 256-entry RX ring and aggregation, the same five-second
capture received 100 WMI beacons and seven HTT beacons across 64 completed
HTT buffers. Read-only PM6125 observer checks confirmed L8, L16, L17 and
L23 were enabled at 704, 1800, 1304 and 3200 mV during the successful probe.
A subsequent 20-channel passive scan received 13 beacons from 11 distinct
access points. A station trial matched the profile supplied over USB and
received successful 802.11 authentication and association responses from
the access point. In later runs, the WPA2 exchange completed, the firmware
acknowledged both key installs, DHCP issued an IPv4 lease, and the router
replied to ARP over the WLAN link. The packet test passed twice, including
an image rebuilt from the checked-in probe using the existing VioletOS
station parser and hostap supplicant.

The standalone probe exercises the hardware before the seL4 Radio service
owns it. The seL4 build with WLAN firmware adds the Settings scan and WPA2
join path. The loader snapshots modem EFS, stages the signed image, and installs the
WLAN DMA mapping. The supervisor requests authentication and releases the
modem from reset once the kernel interrupt controller and Radio mappings are ready. The Radio process serves the modem and
drives the WLAN queues, and reports a connection after lwIP acquires a DHCP
lease. This path requires WPA2-Personal with CCMP and without mandatory
management frame protection. [Fogona WLAN probe](../../spikes/fogona-wlan/README.md)

### Extract WLAN firmware

To stage these files for native radio development, run the extractor against
the same local RETUS ZIP used for touch. It checks the factory radio image
digest, compares the metadata to its header and authentication segment and bounds each loadable segment
against the modem reservation. It also extracts the 89,000-byte retail modem
EFS seed from `fogona_ret.img.gz` inside `fsg.mbn`. The modem's RMTFS
`/boot/modem_fsg` read expects the decompressed seed. In handset trials,
serving that seed let the modem advertise additional services. The resulting
archive stays under `build/`.

```sh
build/sel4/venv/bin/python -m pip install dissect.extfs
build/sel4/venv/bin/python targets/moto-g-play-2024/extract_wlan.py /path/to/factory.zip
python3 targets/moto-g-play-2024/build.py --out build/sel4/fogona-wlan --timeout-sec 90 \
    --wlan-firmware build/moto-fogona/wlan-firmware.tar
```

A Wi-Fi image always carries the audio DSP and speaker files too; the builder
takes them from the shared cache unless they are passed explicitly.

Use `fastboot boot build/sel4/fogona-wlan/boot.img` and collect loader and
Radio status with `fogona-host all`. Check the reported device before
booting when multiple handsets are connected. `wifi_stage` reports Radio
startup (1), GLINK connected (2), scan complete (3), joining (4), WPA2
authorized (5), and a DHCP lease (6). The later firmware and DMA milestones
have been measured with standalone probes. Settings association and DHCP
have also been observed on the handset, as described below.

The seL4 WLAN trials completed Settings scans, then intermittently stopped
responding. One trial stalled during modem startup on Home before any scan.
Timed builds arm the independent AP watchdog, which recovered the handset
to Android on slot A. A timed control boot with modem startup disabled
remained responsive on Home for 90 seconds. Fogona skips the launcher's
virtual radio restore, so Settings and the saved-network connector control
when RF scanning starts.

A RAM trial that kept the modem services running with WLFW activation
disabled also stalled. Its last status was a TFTP acknowledgment for a
block of the WLAN DSP firmware. This reproduces the stall before RF
scanning and narrows further investigation to modem bring-up and firmware
transport.

The Radio transport now keeps GLINK intents through FIFO backpressure,
handles TFTP acknowledgments while outbound data is queued, and combines
the modem notifications from a poll. The integrated seL4 trials still
stalled before a Settings join. A fresh run of the standalone probe
completed WPA2 and obtained a DHCP lease on the same handset.

With modem startup moved to the supervisor, Settings joined a WPA2 network
and acquired a DHCP lease on the handset. A subsequent boot rejoined the
saved network and acquired another lease. USB stopped responding 12 seconds
after that lease. A separate run with runtime UFS access disabled also lost
USB during the Settings test.

Timed boots service the AP watchdog from the timekeeper. USB runs in a
separate thread. USB status includes completed USB polls, Radio poll entry
and exit counts, and the sampled modem SMP2P state and change count.
During a DHCP wait, the Radio counter showed approximately 180,000 polls
per second. The Fogona receive path now sleeps for one millisecond when
the receive queue is empty. On the next saved-network boot the rate fell
to 1,003 polls per second during DHCP. USB was last responsive 23.7 seconds
after the lease, and Android subsequently reported a watchdog reset.
A host replay also verified that an RMTFS
reply blocked by the transmit queue or a missing peer receive buffer is
sent once when capacity returns.

### Wi-Fi throughput

Measured on November 30, 2026 on ZY22N3S4JG (RAM trials with `fastboot boot`), a few meters from a dual-band WPA2 router whose 5 GHz radio sits on DFS channel 132: Radio itself downloaded 20 MB three times over one lwIP connection from a server on a Mac on the same network, which timed the transfers and read macOS's TCP_CONNECTION_INFO (a measurement-only build, not in the tree).

| Build | Download | Round trip | Retransmitted |
| --- | --- | --- | --- |
| main at `bd68ec7` | 13.7-14.2 Mbps | 7 ms | 1.1-1.3% |
| DFS scan, 5 GHz first, 32-frame queue, no receive naps | 26.7-27.4 Mbps | 2-5 ms | 0 |
| And 64 KiB socket rings | 41.5-42.3 Mbps | 10-15 ms | 0 |

- **Band.** The WMI scan ([modem_smem.c](wlan/modem_smem.c)) listens on DFS channels 52-64 and 100-144 as well (passive, DFS-flagged), Settings lists a network's 5 GHz row first, and a network saved on its 2.4 GHz radio is joined on a 5 GHz one with the same name and security ([scan.rs](wlan/scan.rs) `faster`).
- **Receive path.** `radio_l2_recv` no longer naps 1 ms when its queue is empty (it did after every batch of frames), Radio's loop naps only when a pass took no frames ([service.rs](wlan/service.rs)), and the queue of received Ethernet frames holds 32 instead of 8 ([fogona-wpa-wire.inc](wlan/fogona-wpa-wire.inc)): one HTT indication carries many, and past the queue they were dropped and resent.
- **Window.** Open apps' sockets have 64 KiB receive rings here too (`wide_sockets` in [net.rs](../../runtime/open/net.rs), `VIOLET_WIDE_SOCKETS` for Radio's [sockets.c](../moto-g-pure/ip/sockets.c) and lwIP's window). The 0x24d000-byte region sits in clean DRAM at `0xc4000000` (`FG_PA_NET`, below the scratch region), mapped by the first rows of `fg_ram_devices`, and the [loader](loader/loader.c) zeroes it at every boot so no slot of an earlier boot survives. With it the round trip grows to 10-15 ms with no loss: frames now queue in Radio's own receive path rather than on the air.
- **802.11n** (HT20 in the vdev's channel and the peer's WMI_PEER_ASSOC: QoS and HT flags, MCS 0-7, the short guard interval, values from Linux's ath10k) was tried at both windows: 21.7-23.8 Mbps at 16 KiB and 36.7-37.0 Mbps at 64 KiB, below legacy rates each time, so it is not in this build. The firmware handles block-ack sessions itself.

### Kernel console freeze

The Fogona RAM console occupies 64 KiB at `0xaf000000`. The kernel
inherited a 4 KiB mapping from the serial UART device rule. With its
12-byte header, the console could hold 4,084 bytes of output before the
next character touched an unmapped kernel address. This made a busy
WLAN boot freeze at different times as interrupt diagnostics accumulated.
An archived image last returned 3,958 console bytes before the watchdog
reset. On the corrected handset a 140-byte `Spurious interrupt!` record
crossed the boundary, from byte offset 4,037 to 4,177 of the payload.
USB continued serving diagnostics and Home completed its HTTPS request.
On a second temporary boot the phone remained responsive through 444.7
seconds after DHCP, including a new Settings scan. The last sample
contained 16,217 console bytes.

The build checks that seL4 generated all sixteen console frame mappings.
The last 64 bytes of the reservation hold numeric timekeeper, USB, Radio
and modem progress. When the record survives a warm reset, the next
VioletOS boot includes it in the `prev_*` fields of USB status.

## Boot slots and handset acceptance

On November 28, 2026, stock Android completed boot on slot A and the
bootloader marked A successful. B remained unbootable. The earlier work
had written `vendor_boot_b`, `dtbo_b`, `vbmeta_b` and `boot_b`. Motorola
rejected activation of B. On November 29, a read-only UFS audit matched all
12 slot A bootloader images to the signed RETUS `-21` factory bundle. The
corresponding slot B image ranges were all zero, including `xbl_b`,
`xbl_config_b` and `abl_b`. The bootloader reported zero retries on B. The
bundle's embedded recipe uses unsuffixed partition names.

After the console fix passed the handset trial, fastboot wrote the untimed
VioletOS image to `boot_b` and each signed firmware member to its explicitly
suffixed B partition. A read-only UFS audit then matched the CRC32 of all
twelve image ranges on each slot to the factory payloads. Fastboot accepted
`set_active b`, reported B bootable and A successful, and accepted a normal
reboot. For the subsequent installation, display observation and Wi-Fi test
results, see the [storage migration record](storage-migration.md#handset-verification-on-november-29-2026).

Use a temporary timed boot for handset testing. Capture USB status around a
physical press and release on Settings, then confirm the Settings launch in
the Open Runtime log. The host’s `touch` command needs [USB access](#usb-access);
the panel goes on working beside it.

### USB access

For a timed developer build that uses the port for a serial adapter, see
[experimental USB host mode](usb-host.md). The following diagnostics apply
to normal device-mode builds.

A computer on the cable can look at the screen, touch it, read the logs and
install apps only while **Settings › USB access** is on. It is off on every
image. Display asks for it on its own screen, with the passcode where there is
one; turning it off asks nothing and takes effect at the next request. Storage
keeps it in the sealed key block ([crypt](../../services/storage/README.md)),
so after a restart it counts once `/data` is open. While it is on the status
band shows a USB mark.

| | Off, or not known yet | On | On, with a passcode pad or a system question up |
|---|---|---|---|
| Finding the phone, restart, restart to bootloader (0x5e, 0x5f) | yes | yes | yes |
| Status (0x51) | a short health text | all of it | all but touch, motion, microphone and the display's frame counters |
| Wi-Fi counters (0x57), kernel log (0x52) | no | yes | yes |
| Installing apps and files (0x48–0x4b) | no, see below | yes | yes |
| Audio bench (0x4e), fingerprint service (0x56) | no | yes | yes |
| The screen (0x55) and touches (0x54) | no | yes | no |
| Enrolling, confirming or erasing a fingerprint (0x56 with 2, 6, 7) | no | no | no |

With a passcode, a locked phone counts as off until it is unlocked; without one
the phone never locks. The short status has `usb_access` (0 off or not known, 1
on, 2 on and waiting for the phone to be unlocked), `usb_private` (1 while a
system question is up), `healthy` (the supervisor's first health check passed)
and `usb_test_image`.

A phone nobody has set up (no passcode, no paired Mac, `/data` open) takes its
two publishing keys, `/data/.publish-key` and `/data/.publish-code`, once each
(the same key again is taken too, in case the cable went before the phone's answer),
so a station can provision it before it is handed over. Right after a flash
`fogona-host` waits for the phone to start, for at most a minute. A phone that is
set up, or has a key, takes a new one only with USB access on.

When the phone refuses, `fogona-host` ends with **exit code 4** and says what to do:

| Standard error | When |
|---|---|
| `USB access is off. On the phone: Settings, USB access, then Allow. If it is on already, unlock the phone once.` | off, or on and not unlocked since the phone started |
| `The phone is locked. Unlock it and try again.` | on, with a passcode, locked |
| `The phone is showing its passcode pad or a question. Answer it on the phone first.` | `touch`, `screenshot` |
| `Fingerprints are added and removed on the phone: Settings, Fingerprint.` | `fp enrol`, `fp delete`, `fp clear` |
| `This phone is already set up or has a key. …` / `The phone is still starting. …` | a publishing key |
| `The phone refused that just now. Try again.` | it changed while the request ran |

`status` itself always works (exit code 0); while access is off it prints the short
text and, on standard error, the first or second line above. `violet-moto`,
`tools/moto.py`, `tools/violet_dev.py`, `tools/locomo_usb_sync.py` (and the Mac app's
USB music sync, which runs it), the eval and soak scripts and `moto-package` pass the
same sentences on ([usb_access.py](../../tools/usb_access.py), host tests in
[test_usb_access.py](../../tools/test_usb_access.py)). An image from before this
answers everything, as it did. After a restart `tools/moto.py` and
`tools/violet_dev.py handset` take `healthy 0x1` and no faults for an answer when
they may not read the log, and say that Home was not checked. `tools/moto.py install`
then writes the image only with `--seen-home`: you saw Home on the phone.

Home and Settings also have keys of their own about the system: **Install** and
**Try it first** on an offer, the official update, **Keep** and **Go back**. None is
accepted within a minute of a touch from the cable, or of the cable letting go of
a finger it held (`error touch the phone`); the app then asks for a tap by hand a
minute later, on the card that was tapped or, in Settings, by the key’s name. **Go back now**, for a system that is only tried, says the same,
though it is an ordinary restart, which a computer may ask for anyway. What
Display asks afterwards, to install, try, keep or go back, the cable neither
sees nor answers.

The USB worker makes one check for every vendor request
([usb_access.h](usb_access.h)), against a word Display writes in its status
page before it draws a pad or a question. A screen row is checked again after
it is copied, and an install again as it is handed over; the Open Runtime then
checks it on its own. A blank or unknown word, a Display that has not started
and a supervisor that is stopping all mean off. The host tests are
[usb_access.rs](../../tests/integration/scenarios/usb_access.rs).

**Test images only.** `VIOLET_TEST_USB_PROMPTS=1` builds an image in which, with
USB access on, a computer can also see and answer the phone's own questions and
its passcode pad. The build says so, the status says `usb_test_image 0x1`, and
the build refuses it with `VIOLET_RELEASE=1`. The image carries a mark: the
release key does not sign it ([ota_bundle.py](../../tools/ota_bundle.py)), and
`tools/publish_ota.py` puts it on no channel but `test`. `./violet-moto` builds one
for the command at hand and does not keep it for the next. Use it on a bench phone
that nobody carries.

It is also the way to see why an image never gets as far as Home: until Display has
started, `fogona-host log` and the whole fault record (`last_fault0`–`5`,
`open_fault0`–`5` in `status`) answer on a test image with USB access off. Any other
image says only `healthy 0x0` and the first word of each fault. Build the same
sources with the option and start the image from memory.

### Installed-boot USB diagnostics

The USB worker starts after the supervisor maps the reset trace and records
its phase before each controller step. On a subsequent VioletOS boot, the
`prev_usb_*` fields describe the preceding run if the bootloader preserved
the RAM console across reset.

| `usb_phase` | Last step reached |
| --- | --- |
| 0 | USB worker had yet to start |
| 1 | Waited for DWC3 to halt |
| 2 | Requested a device core reset |
| 3 | Configured control endpoints and armed the setup transfer |
| 4 | Started the controller |
| 5 | Enabled the USB power domain |
| 6 | Enabled the USB clocks |
| 7 | Started the high-speed transceiver |

`usb_reset`, `usb_connect` and `usb_setup` count USB bus resets,
connection-complete events and setup packets. `usb_cmd_error` saves the first
failed endpoint command. Bits 31–24 contain the endpoint, bits 19–16 contain
the command, and bits 15–12 and 10 contain the DWC3 status and busy flag.
The trace holds only numeric boot state.

When the computer drops a request half way, the phone ends that transfer and
waits for the next request ([usb_ep0.h](usb_ep0.h)). If the controller refuses
that four times in two seconds, the phone resets its USB controller: the Mac
sees it leave and come back, and the upper half of `usb_reinit` counts it.
In `usb_ep0`, bits 8 and 9 are the transfers under way, bits 16–19 the stage of
the request, and bits 20–27 and 28 up the last transfer index of EP0 OUT and IN.

If the installed image shows Home while the Mac sees no USB device, note
whether a finger tap opens Settings. After a warm return to bootloader
Fastboot, temporarily boot the same build and sample `fogona-host status` for
`prev_usb_*`, `prev_wire` and `prev_ticks`. A missing previous trace means
the RAM record was unavailable on this boot. In bootloader Fastboot, use
`getvar current-slot`, `getvar slot-successful:b` and
`getvar slot-retry-count:b` to check slot selection, success and retries.

In the November 29 trial, Fastboot reported slot B active with six retries
left and `slot-successful:b: no` after the installed image had displayed
VioletOS. A temporary boot of the new WLAN image from that state reached
Home and enumerated over USB. Settings scanned and joined the saved Wi-Fi
network. USB reported one bus reset, one connection and setup traffic
with zero endpoint errors, and remained responsive after DHCP. The host
sent a reboot-to-bootloader request, then lost USB without seeing Fastboot
again. Retention of the new counters across that reset remains unverified.

The untimed image from PR #78 at `f7f115f` (SHA-256
`c926f8473b8c6a2d066455e47d35a5bed528720a2f8c22341bbaa7845e8e9fa7`)
passed the temporary Settings scan, saved-network join and DHCP check. Fastboot
wrote those exact bytes to `boot_b`, selected B with seven retries, and rebooted.
The operator opened Settings by finger and saw Wi-Fi connected on the installed
boot. The Mac did not enumerate a USB device. This isolates the symptom from
Home, touch and Wi-Fi. With Android A selected as a fallback, a separate
warm-reset experiment reached Android after acknowledging the USB request for
Fastboot. ADB then returned the phone to Fastboot.

The stock RETUS vendor image includes `libboot_control_qti.so`. Its
`mark_boot_successful` entry has distinct misc and GPT implementations. The
GPT path selects the running slot, updates the success attribute in both GPT
copies and recomputes their CRCs. The G Pure’s misc-record writer alone is
insufficient evidence for enabling the same writer on Fogona. Fastboot
reported four tries remaining on B before the fresh install, down from six
earlier in the session.

Unplugging and reconnecting the cable with Settings open also left the
Mac’s USB registry empty. Selecting Android A for temporary trials gave
a working ADB route back to Fastboot when a reset ignored the IMEM request.

Settings → About shows the last USB startup step on the running handset.
An endpoint failure shows the endpoint number, command and hardware status.
The USB worker retries failed startup after two seconds.

On the installed image, bringing up the GCC USB domain and bus clocks alone
reached “Preparing endpoints” while the Mac saw no device. After adding
the Femto USB2 PHY reset and board tuning, selecting UTMI as the high-speed
controller clock and enabling retries, a normal slot B boot enumerated as
`VioletOS Fogona`. The Mac read status and logs, opened Settings by sending
touch events, and continued to receive replies after Wi-Fi obtained a DHCP
lease. After a manual reboot and cable reconnection, the Mac again read logs,
opened Settings and observed DHCP with zero endpoint errors. Finger touch
briefly stopped responding before that reboot and worked afterward.
The tested image SHA-256 was
`462c11c3dcd19052456a7b551b2da6b67859bb09feb1f46eafb74dd87ab8d713`.

The touch interruption was traced to the USB input mailbox. After an injected
finger-up, Touch kept reading the synthetic sample and skipped the Chipone
panel. Touch now consumes the release once, and a USB reset or disconnect
clears the pending input. On the fixed slot B build, the physical panel read
counter advanced after each of three USB taps with zero SPI or USB endpoint
errors. A subsequent finger tap opened Settings.

### Returning to bootloader Fastboot

The RETUS kernel sets the Motorola reboot-to-bootloader bit in the PM6125
DVDD spare register and the Gen2 bootloader reason in the soft-reboot spare
register. The Power service prepares those two fields on its PON channel
and verifies their readback. The USB worker then writes the IMEM restart
reason and requests a system reset. If preparation fails, the handset keeps
serving diagnostics. In `fogona-host status`, `reboot_error` is 1 when Power
is unavailable and 2 when the preparation call fails.

To verify a temporary build, boot it with Fastboot, wait for Home in
`fogona-host status` (for `healthy 0x1` while USB access is off), then run `fogona-host reboot-bootloader`. Confirm the
same handset returns in `fastboot devices` and answers `getvar product` with
`fogona`. The USB acknowledgment alone establishes only that the command
reached the handset.

The matching Motorola release contains the [restart sequence](https://github.com/MotorolaMobilityLLC/kernel-msm/blob/MMI-U1TFS34.100-35-14-1-21/drivers/power/reset/msm-poweroff.c#L438-L453)
and the [PMIC restart-reason encoding](https://github.com/MotorolaMobilityLLC/kernel-msm/blob/MMI-U1TFS34.100-35-14-1-21/drivers/input/misc/qpnp-power-on.c#L435-L455).

### Installing apps over USB

With [USB access](#usb-access) on, `fogona-host bundle-push=NAME[:TITLE] < FILE.vbdl` installs a VBDL1 bundle
into `/apps/NAME`, as `moto-package bundle-push` does on the Moto G Pure:

```sh
build/sel4/fogona/fogona-host "bundle-push=myapp:My App" < myapp.vbdl
```

The supervisor's USB worker offers a high-speed bulk OUT endpoint (EP1, 512-byte
packets) alongside endpoint 0:
1. The host sends request `0x4b`. The worker arms one 64 KiB bulk transfer as
   sixteen chained TRBs, one per page of the install window.
2. The host sends the block. A short final block ends the transfer; if it
   fills its last 512-byte packet, the host adds an empty packet to end it.
3. The host commits the block with `0x49` (file offset, length and name), and
   reads `0x48` until the Open Runtime's done serial matches.

The window is a control page plus 64 KiB of data, at `0x0e100000` in the
supervisor and at `0x09500000` in the Open Runtime (`runtime/open/mod.rs`
`usb_installs`). A commit that arrives before the controller reports its block
waits for that report. Without the endpoint, the host falls back to 4 KiB
control writes (`0x4a`). macOS leaves the device unconfigured, so
`fogona-host` selects configuration 1, which also starts the endpoint.

On December 1, 2026, a 48 MiB test bundle took 16.6 s to install (3.0 MB/s)
over bulk, against 46 s over control writes. The bulk transfers themselves took
1.3 s (about 38 MB/s). The Open Runtime's 64 KiB writes to `violetdata` took
the rest, about 17 ms a block. While an install is running, the Open Runtime
polls every millisecond, not every 16 or 50 ms.

Installed apps get 128 MiB of the 500 MiB `violetdata` volume
(`storage_layout.rs`), so a larger bundle, such as Ladybird's 254 MiB, needs a
new layout first.

## Marking a healthy slot B

The supervisor waits for the healthy-boot interval and for Storage to
serve before requesting a mark. Storage verifies the primary and backup GPT
on the boot partition’s UFS unit (LUN 5 for B, LUN 3 for A), locates the
active boot entry, and matches the installed ARM64
image’s build stamp against the one the loader passed to Storage. A RAM
trial of a different image leaves the installed slot’s trial state intact.

The Motorola boot-control HAL sets bit 6 of byte 54 in the boot partition
entry. Storage updates the backup entry and header first, updates the primary
copy second, and flushes and rereads each change. It checks both header
and entry CRCs. An interrupted update can resume from the valid copy.
The data volume stays on LUN 4. In USB status, `mark_attempts` counts
requests. `mark_result` is 0 before a request finishes, 1 for an already
healthy slot, 2 for a completed write, 3 for a refused or failed mark, and 4
for a try that ran well and was left unmarked.

On November 30 the first installed mark changed both GPT copies. Bootloader
Fastboot reported `slot-successful:b: yes` and six retries. After another
normal boot, Storage reported result 1 and Fastboot still reported six
retries. Slot A also remained successful.

## Trying a system first

A system that its owner only tries (`update ask try`) is switched to like any
other, with two bytes written differently: its slot gets one boot try
(byte 54 is `0x0f`, not `0x37`) and the proven slot priority 1, not 2
([slot_health.rs](slot_health.rs) `TRY_ATTR`). Its first start spends the try.
The bootloader finds none left at the next one, makes the slot unbootable and
starts the other slot, with no code of VioletOS involved.

Every switch moves `bBootLunEn` before it writes the records. If the records
name another slot than the one whose bootloader runs, that bootloader ignores
the successful bit, uses up the named slot’s tries in resets, and then gives it
seven tries and starts it: a try would no longer go back by itself. A switch
that fails puts the boot LUN back, unless the new slot’s record is written
already.

A start is a try while the running slot is active, not successful and has at
most one try left, and the other slot is successful, not active and has
priority 1. Every other switch writes priority 2, a kept slot is successful,
and the bootloader gives a slot it goes back to seven tries and clears its
successful bit, so it is on trial itself until its next mark.

The supervisor’s mark request then writes nothing and answers “held”. If the
other slot’s record cannot be read, it fails rather than marks, and
`update info` answers an error, not that the system is kept. The owner’s
yes on Display marks the slot as above, and both GPT copies are read back.
[USB access](#usb-access) is in the key block, which belongs to no slot: both
systems have one switch, and a change made during a try stays after going back.
That holds between systems that have the switch. One built before it does not
look at it and answers the cable as before, and clears the setting when it is
unlocked with a passcode: back on this one, USB access is off until it is turned
on again. `tools/owner_os.py source` therefore says `tries` only of a checkout
that has both.

- An older system knows no tries and marks itself, so it stays without asking.
  The other slot is untouched, and Settings still goes back.
- A start in the bootloader’s charger mode ignores tries: a phone that was off
  and is started by its charger may start the tried system once more.
- After going back, updates are refused for about 20 s, until the mark.

On screen, Home’s sheet for a system from the Mac has *Try it first*, and its
card and Settings > Updates have *Keep* while it is tried. They go by
`update info` (`try=checking`, then `try=on` once it can be kept). What the
owner sees is in the
[developer guide](../../docs/developing-on-your-violet.md#try-it-first), and what
the phone tells the Mac in the
[protocol](../../docs/agent-protocol.md#a-system-from-the-mac).

`tests/integration/storage/fogona_slot.rs` checks the records with the power
cut at every write, and `tests/integration/scenarios/try_first.rs` the phone.
One try and priority 1 come from reading the bootloader’s code and have not
been tried on a handset yet.

## Going back by itself

The bootloader spends one try per start of a slot that is not marked, so a
trial that hangs must reset the phone. The AP watchdog (`0x0f017000`) does
that in every build:

1. [loader.c](loader/loader.c) arms it first, with a 30 s bite, and serves it
   with every line it logs. It reads the bite time back and leaves the
   watchdog off if the register did not keep it (`loader: wdt bite 0x0`).
   Steps that arm the watchdog for themselves (`ufs_fw.c`,
   `wlan/bootstrap.c`, `fp_probe.c`) leave it armed if the loader did.
2. The supervisor's health check serves it every 100 ms, not the timekeeper,
   which would go on if the supervisor were stuck.
3. The mark switches it off for good, about 20 s after the components start,
   and so does a try that would have been marked then (`mark_result` 4).
   So does a refused mark if the slot is not known to be on trial, as for a
   RAM trial. On a known trial a refused mark (a disk that cannot be written)
   leaves it on: Storage is asked again, and the limit below ends the start.

The one time limit is 15 minutes from the first health check, over all
restarts of the components, and only if the running image was found in a slot
not yet marked. The loader looks while it reads the modem’s firmware from UFS
(`ufs_fw: slot on trial`, `slot_trial` in the handoff page), so a Storage that
cannot open the disk does not hide a trial. Storage looks too, before it opens
the data volume, for builds without that firmware. A marked slot, a RAM trial
or slot tables that neither can read have no limit.
A system whose Open Runtime was stopped after repeated faults is never
marked, so on a trial the limit ends it too.
[trial_watchdog.h](trial_watchdog.h) holds the decision, and
`tests/integration/scenarios/corewait.rs` checks it.

It is not served for life, because then every long wait of the supervisor
(the digest of an update, a flush, a sleep added later) could reset a phone
that works. A kernel halt resets through PSCI in any case. The price is that
a marked system that freezes later stays frozen, and so does a try; holding
Power restarts it, and a try then goes back.

`--timeout-sec` builds serve it from the timekeeper with a 12 s bite and
never switch it off.

In USB status, `watchdog_on` is the timer’s enable bit and `slot_trial`
whether the loader or Storage found the slot on trial. The loader logs its whole time
(`loader: ms`) and its longest time without a line (`loader: quiet ms`),
which must stay well below 30,000.

The 30 s bite, the loader’s times and the return to the other slot have not
been tried on a handset yet; a 12 s bite has.

## Physical volume buttons

On RETUS, Volume Up is active-low PM6125 GPIO5 (PPID 0xc4, APID 0x98).
Volume Down is the RESIN input on the same PON peripheral as Power.
Power samples both through its SPMI observer page. Audio reads the result
on a read-only shared page and applies its usual button debounce and repeat.
USB status exposes `audio_volume` (0–15) and `volume_keys` (valid bit 2,
Up bit 0, Down bit 1). On the Moto, two Up presses and a Down press moved
the level from 12 to 13 to 14 and back to 13.

## Physical speaker bring-up

The RETUS device tree and stock Android identify two Awinic amplifiers on
GENI I²C SE2 (addresses `0x34` and `0x35`). The factory `aw882xx_acf.bin`
identifies AW88261 profiles. The `speaker` route in
`mixer_paths_bengal_idp.xml` selects Music on both. The board routes
digital audio through LPASS and exposes the GPR channel `adsp_apps` on
the AP/ADSP GLINK edge (remote host 2, mailbox bit 8).

To build the standalone DSP trial from the same RETUS factory ZIP used for
Wi-Fi, run the following with the extraction dependencies installed.

```sh
python3 targets/moto-g-play-2024/extract_wlan.py /path/to/factory.zip --audio-dsp --out /tmp/fogona-audio-dsp.tar
python3 targets/moto-g-play-2024/build.py --audio-firmware /tmp/fogona-audio-dsp.tar --out build/sel4/fogona-audio
fastboot boot build/sel4/fogona-audio/boot.img
```

Use a temporary boot for this image. The separate build keeps the image below
the handset’s observed FDT address and omits the WLAN payload. The audio DSP
uses PAS ID 1 and the factory reservation at `0x53800000..0x55600000`.
A 28 MB trial returned to VioletOS and logged a successful PAS
authentication of all 35 load segments. The DSP acknowledged GLINK v1 and
opened GPR channel 1. The firmware can return a generic startup error before
SPF is ready. The loader retries on advertised intents until the DSP is ready.

For the physical output trial, supply two files from the same RETUS vendor
partition. The build checks both digests. The image plays a 341 ms, 750 Hz
stereo tone during loader startup when both speaker profiles are supplied.

```sh
python3 targets/moto-g-play-2024/build.py --out build/sel4/fogona-audio \
  --audio-firmware /tmp/fogona-audio-dsp.tar \
  --speaker-acdb "$VENDOR/etc/acdbdata/bengal_idp/IDP_acdb_cal.acdb" \
  --speaker-profile "$VENDOR/firmware/aw882xx_acf.bin"
fastboot boot build/sel4/fogona-audio/boot.img
```

The trial connects the factory deep-buffer PCM stream directly to the protected
speaker device subgraph. Opening the full factory graph stalled at the playback
processing subgraph `0xb0000008`. The digital codec power vote and primary
3.072 MHz MI2S bit clock let both AW88261 receivers lock (`SYSST = 0x11`).
The stock DSP accepts V2 write-buffer commands. On the handset it acknowledged
a 64 KiB stereo buffer and released its mapping. The SMMU grants audio stream
ID `0x1c1` read access to those 16 pages. The operator heard the tone. On the
amplifier feedback line the 750 Hz component dominated the 500 Hz control for
nine successive 40 ms windows, then returned to its idle range.

### Daily Music playback with Wi-Fi

The daily image needs both signed firmware archives and the matching RETUS
calibration and amplifier files from the [factory firmware cache](#factory-zip-and-extracted-firmware).
With no arguments the builder reads all four from the cache; the flags below
override them.

```sh
vendor="$fw_cache/service-ref/vendor-files"
python3 targets/moto-g-play-2024/build.py --out build/sel4/fogona-daily \
    --wlan-firmware "$fw_cache/wlan-firmware-efs.tar" \
    --audio-firmware "$fw_cache/audio-dsp.tar" \
    --speaker-acdb "$vendor/etc/acdbdata/bengal_idp/IDP_acdb_cal.acdb" \
    --speaker-profile "$vendor/firmware/aw882xx_acf.bin"
fastboot boot build/sel4/fogona-daily/boot.img
```

The loader packs repeated modem firmware pages once and checks the full image
extent against the stock device tree. It prepares the DSP graph with muted
amplifiers. During playback, Audio writes 48 kHz stereo samples into a 64 KiB
pool at `0xc5210000`. Dedicated SMMU tables at `0xc6900000..0xc6902fff`
grant the DSP read access to that pool. Radio owns the GLINK queues and
returns each block to Audio after the DSP acknowledges its address, token
and mapping. Power serializes amplifier and fuel-gauge access on SE2.
The initial speaker volume is 12 of 15. Audio applies the selected gain once
and sends the samples to the DSP. Each amplifier uses the level from its
factory Music profile (−2.375 dB on RETUS) and powers down when playback
stops. The graph and bit clock
stay reserved until reboot. This backend exposes the built-in speakers.

Open Music from Home and select a local MP3 under All Songs. In USB status,
`audio_blocks` counts submitted buffers, `audio_frames` counts frames the
DSP consumed, and `audio_peak` records the highest absolute PCM sample in
those buffers. Check that frames advance, `audio_errors` stays zero and
`wifi_stage` stays at 6 (DHCP).

On the XT2413-2, the same image played a saved four-second MP3 after both a
temporary boot and a normal slot B boot. The installed run acknowledged
217,088 frames by the time playback drained after pause, with zero errors
and Wi-Fi connected. Fastboot subsequently reported B successful with six
retries. Temporarily selecting A to renew B's trial cleared A's success
flag. A remained bootable with seven retries.

In the subsequent listening test, the old diagnostic attenuation left the
saved MP3 at a peak of 22 on the signed 16-bit scale. With the PCM divider
removed, a three-second MacBook microphone check picked up both the 330 Hz
and 440 Hz notes. At startup volume 12 with the factory amplifier settings,
the operator confirmed a comfortable listening level. Music’s Now Playing
screen provides a volume slider and +/− controls.


### Built-in microphone and wired jack

The onboard microphone uses WCD937x ADC1 and a 16 kHz mono capture graph.
Radio starts the graph on demand, drains the last DSP read before stopping it,
and publishes completed buffers to Audio. The DSP can write a dedicated 4 KiB
capture page. Its 64 KiB playback mapping stays read-only.

On a temporary XT2413-2 boot, the microphone captured the 330 Hz and 440 Hz
notes from Music in playback order. With Music paused, replay of the recorded
clip sent 192,064 frames to the DSP and stopped. Repeated recordings completed
with zero capture errors while Wi-Fi remained connected.

Daily images route Music to the 3.5 mm jack when headphones are plugged in
and to the built-in speakers when unplugged. On the XT2413-2, both reference
notes were audible through wired headphones. The playback graph uses the
primary render port for the 48 kHz stereo codec DMA endpoint and a separate
port for the speakers. The WCD937x headphone amplifiers run in Class AB mode.

For bench builds, add `--audio-bench` to the handset build command. The USB
host tool then accepts `mic-record` (up to four seconds), `mic-stop`,
`mic-play`, `route-speaker`, and `route-auto`. Restore automatic routing
after a speaker reference test. USB status exposes capture counts, errors,
and tone levels. The clip stays on the phone.

### Reading a supervisor stop on the handset

A red bar to the right of the green wiring marks means the supervisor entered
its fatal stop handler. Home may still be visible underneath. The handler
requests a reset after 20 seconds. When the top of the framebuffer is mapped,
the row above the bars shows eight hexadecimal fields, from left to right.
They are the service-group generation, component ID, fault label, first two
fault-message words (PC and address for a VM fault), first failed check's
source line, check error, and supervisor stop caller. A component ID with a
zero label can come from stall detection. A previously recorded fault can
precede the fatal check. Decode addresses against the exact image being run.
