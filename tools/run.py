"""Launch the seL4 QEMU target with an SDL view of guest display memory."""
from pathlib import Path
import sys
from emulator_endpoint import endpoint_peer
from net_relay import Relay as NetRelay
import os
import binascii
import hashlib
import json
import platform
import plistlib
import re
import selectors
from qemu_power import Monitor
import shutil
import signal
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
IMAGE = ROOT / "build/sel4/qemu"
# IMAGE is the 32-bit (AArch32) system (VIOLET_ARCH=aarch32, make qemu32-image).
# The default, AArch64 (targets/qemu64/stack.py, make qemu-image), has its image
# directory here, and the board whose emulator, CPU and memory it boots with
# (targets/board/qemu64.json).
IMAGES = {"aarch32": IMAGE, "aarch64": ROOT / "build/sel4/qemu-aarch64"}
sys.path.insert(0,str(ROOT/"system/package-manager"))
sys.path.insert(0,str(ROOT/"image/packages"))
sys.path.insert(0,str(ROOT/"targets/board"))
from manage import launch_catalogs, acknowledge_rollback


def arch_of(arch=None):
    """`arch`, or VIOLET_ARCH (aarch64 unless set; image/packages/violet_arch.py)."""
    import violet_arch
    return arch or violet_arch.selected()


def image_for(arch=None):
    """The image main() boots: IMAGE as it is now for AArch32 (tests point it
    at their own image), the AArch64 directory otherwise."""
    arch = arch_of(arch)
    return IMAGE if arch == "aarch32" else IMAGES[arch]


def boot_devices(image, arch):
    """The emulator binary, machine options and the -device loaders that start
    `image`: the 32-bit loader zImage and its entry stub, or the AArch64 image
    at the load address its plan (qemu64.json, targets/qemu64) names."""
    if arch == "aarch32":
        cmd = ["qemu-system-arm", "-machine", "virt,gic-version=3,virtualization=on", "-cpu", "max"]
        for name, address, entry in [("zImage", "0x45000000", ""), ("handoff.dtb", "0x47880000", ""),
                                      ("entry.bin", "0x44000000", ",cpu-num=0")]:
            cmd += ["-device", f"loader,file={image/name},addr={address},force-raw=on{entry}"]
        return cmd[:5], cmd[5:]
    import board as boards
    plan = json.loads((image/"qemu64.json").read_text())
    board = boards.load(plan["board"])
    if board["arch"] != arch:
        raise SystemExit(f"{image}: built for {board['arch']}, not {arch}")
    spec = board["emulator"]
    devices = ["-device", f"loader,file={str(image/plan['image']).replace(',', ',,')},addr={plan['load']:#x},force-raw=on",
               "-device", f"loader,addr={plan['entry']:#x},cpu-num=0"]
    return [spec["binary"], "-machine", spec["machine"], "-cpu", board["cpu"]], devices

RAM_SIZE = 1024**3
# The emulator's Wi-Fi: two open networks and a WPA2 one (password "violet-home").
DEFAULT_NETWORKS = ["VIOLET LAB", "GUEST WIFI", {"name": "VIOLET HOME", "password": "violet-home"}]

def _hvf_preflight(emulator_binary):
    """Return (True, None) if host and `emulator_binary` can run QEMU -accel hvf."""
    if sys.platform != "darwin" or platform.machine() != "arm64":
        return False, "Apple Hypervisor requires Apple Silicon macOS"
    hv = subprocess.run(["sysctl", "-n", "kern.hv_support"], capture_output=True, text=True, check=False)
    if hv.returncode != 0 or hv.stdout.strip() != "1":
        return False, "kern.hv_support is unavailable"
    resolved = emulator_binary if ("/" in emulator_binary or os.sep in emulator_binary) else shutil.which(emulator_binary)
    if not resolved or not Path(resolved).is_file():
        return False, f"QEMU binary {emulator_binary!r} not found"
    verify = subprocess.run(["codesign", "--verify", resolved], capture_output=True, text=True, check=False)
    if verify.returncode != 0:
        return False, f"codesign verification failed for {resolved}"
    ent = subprocess.run(
        ["codesign", "-d", "--entitlements", "-", "--xml", resolved],
        capture_output=True,
        text=True,
        check=False,
    )
    if ent.returncode != 0:
        return False, f"unable to read entitlements on {resolved}"
    raw = ent.stdout
    start = raw.find("<?xml")
    end = raw.rfind("</plist>")
    if start < 0 or end < 0:
        return False, f"{resolved} has no XML entitlements"
    try:
        plist = plistlib.loads(raw[start : end + len("</plist>")].encode("utf-8"))
    except Exception as exc:
        return False, f"invalid entitlements plist on {resolved}: {exc}"
    if plist.get("com.apple.security.hypervisor") is not True:
        return False, f"{resolved} lacks com.apple.security.hypervisor entitlement"
    return True, None


def resolve_accel(emulator_binary, arch, accel=None):
    """Resolve effective accelerator ('hvf' or 'tcg') and optional fallback reason."""
    raw = accel if accel is not None else os.environ.get("VIOLET_EMULATOR_ACCEL")
    if raw is None:
        return "tcg", None
    policy = str(raw).strip().lower()
    if policy == "":
        return "tcg", None
    if policy not in ("auto", "hvf", "tcg"):
        raise SystemExit(f"Unsupported VIOLET_EMULATOR_ACCEL={policy!r}; expected auto, hvf, or tcg")
    if arch != "aarch64":
        if policy == "hvf":
            raise SystemExit(f"HVF acceleration is unsupported for architecture {arch!r}")
        return "tcg", None
    if policy == "tcg":
        return "tcg", None
    ok, reason = _hvf_preflight(emulator_binary)
    if ok:
        return "hvf", None
    if policy == "hvf":
        raise SystemExit(f"HVF acceleration requested but unavailable: {reason}")
    return "tcg", reason


def machine(image=None, watchdog=False, scenario=0, disk=None, catalogs=(None,None),peer=None,arch=None,accel=None, *, isolated=False):
    arch = arch_of(arch)
    # The default is the directory as it was at import (tests rely on that).
    image = IMAGES[arch] if image is None else image
    if isolated and peer is not None:
        raise ValueError("an isolated guest cannot use a host network peer")
    network="guestport" if peer is not None else "wifi"
    # Keep a virtual NIC for the guest, but give its hub no host uplink.
    netdev = "hubport,id=wifi,hubid=0" if isolated else "user,id=wifi,restrict=on"
    emulator, boot = boot_devices(Path(image), arch)
    chosen_accel, _ = resolve_accel(emulator[0], arch, accel=accel)
    if chosen_accel == "hvf" and len(emulator) >= 5 and emulator[3] == "-cpu":
        emulator = list(emulator)
        emulator[4] = "host"
    # The cores the image's kernel is built for, exactly: its boot core waits
    # for every one (qemu64.json "cores"; the 32-bit image has one unless VIOLET_CORES says).
    cores = (None if isolated else os.environ.get("VIOLET_CORES")) or (str(json.loads((Path(image)/"qemu64.json").read_text()).get("cores", 1)) if arch == "aarch64" else "1")
    cmd = emulator + ["-accel", chosen_accel, "-m", "1G", "-smp", cores, "-display", "none",
           "-monitor", "none", "-global","virtio-mmio.force-legacy=false",
           "-netdev",netdev,"-device",
           f"virtio-net-device,netdev={network},bus=virtio-mmio-bus.8,mac=52:54:00:56:00:01", "-no-reboot"]
    cmd+=["-object","rng-random,id=entropy,filename=/dev/urandom","-device","virtio-rng-device,rng=entropy,bus=virtio-mmio-bus.16"]
    if peer is not None:
        cmd+=["-netdev","hubport,id=guestport,hubid=0",
              "-netdev","hubport,id=routerport,hubid=0,netdev=wifi",
              "-netdev",f"socket,id=httpspeer,fd={peer}",
              "-netdev","hubport,id=httpsport,hubid=0,netdev=httpspeer"]
    if disk is not None:
        cmd += [
                "-drive", f"if=none,id=violetdisk,format=raw,file={str(disk).replace(',', ',,')}",
                "-device", "virtio-blk-device,drive=violetdisk,bus=virtio-mmio-bus.0"]
        volume = Path(str(disk) + ".packages")
        try:
            with volume.open("xb") as stream:
                stream.truncate(4 * 1024**2)
        except FileExistsError:
            pass
        cmd += ["-drive", f"if=none,id=packages,format=raw,file={str(volume).replace(',', ',,')}",
                "-device", "virtio-blk-device,drive=packages,bus=virtio-mmio-bus.24"]
        # The encrypted volume's device root key (tools/root_key.py): a blob beside
        # the disk, never in it, in a page only Storage is given. A stand-in for a
        # hardware key. VIOLET_ROOT_KEY names another blob.
        import root_key
        blob = (None if isolated else os.environ.get("VIOLET_ROOT_KEY")) or root_key.ensure(str(disk) + ".rootkey")
        cmd += ["-device", f"loader,file={str(blob).replace(',', ',,')},addr={root_key.ADDRESS},force-raw=on"]
    cmd += boot
    # Verified boot: the bootloader model's stored rollback floor (tools/ota_boot.py), for the loader.
    if (image/"rollback-floor").exists():
        from boot_manifest import floor_devices
        cmd += floor_devices(int((image/"rollback-floor").read_text()))
    # The open apps' file system image, read by the Open Runtime.
    initfs=image/"initfs.cpio"
    if initfs.exists():
        cmd+=["-device",f"loader,file={str(initfs).replace(',', ',,')},addr=0x4a000000,force-raw=on"]
    inbox=None if isolated else os.environ.get("VIOLET_INBOX")
    if inbox:
        from package_format import inspect
        source=Path(inbox).resolve()
        inspect(source.read_bytes(), arch=arch)
        cmd+=["-device",f"loader,file={str(source).replace(',', ',,')},addr=0x49800000,force-raw=on"]
    # Both QEMU architectures reserve two MiB per catalog (supervisor.c).
    from package_format import catalog_limit
    for address,path in zip(("0x49400000","0x49600000"),catalogs):
        if path:
            if path.stat().st_size>catalog_limit("qemu", arch):raise ValueError("catalog exceeds boot window")
            cmd+=["-device",f"loader,file={str(path).replace(',', ',,')},addr={address},force-raw=on"]
    # Discoverable virtual access points. Profile keys survive scan reordering.
    # An entry is a name (an open network) or {"name": ..., "password": ...} (WPA2);
    # "stalls": true makes that network's WPA2 handshake time out (a weak signal).
    networks=json.loads(os.environ.get("VIOLET_NETWORKS",json.dumps(DEFAULT_NETWORKS)))
    if not isinstance(networks,list) or len(networks)>8:
        raise ValueError("VIOLET_NETWORKS must list up to eight networks")
    names=[n["name"] if isinstance(n,dict) else n for n in networks]
    if any(not isinstance(n,str) or not re.fullmatch(r"[A-Z0-9 -]{1,16}",n) for n in names):
        raise ValueError("VIOLET_NETWORKS must contain up to eight displayable SSIDs")
    ids=[binascii.crc32(n.encode()) or 2 for n in names]
    if len(set(ids))!=len(ids) or 1 in ids:raise ValueError("duplicate or reserved network identity")
    for i,(network,name,identity) in enumerate(zip(networks,names,ids)):
        record=identity.to_bytes(4,"little")+name.encode().ljust(16,b"\0")
        password=network.get("password") if isinstance(network,dict) else None
        if password is not None:
            if not 8<=len(password)<=63:raise ValueError(f"{name}: a WPA2 password has 8 to 63 characters")
            pmk=hashlib.pbkdf2_hmac("sha1",password.encode(),name.encode(),4096,32)
            flags=1|(2 if network.get("stalls") else 0)
            key=flags.to_bytes(4,"little")+pmk
            for offset in range(0,36,4):
                value=int.from_bytes(key[offset:offset+4],"little")
                cmd+=["-device",f"loader,addr={0x49001200+i*36+offset},data={value},data-len=4"]
        for offset in range(0,20,4):
            value=int.from_bytes(record[offset:offset+4],"little")
            cmd+=["-device",f"loader,addr={0x49001100+i*20+offset},data={value},data-len=4"]
    # Explicit simulator input only. Production Radio reads its modem instead.
    gps = os.environ.get("VIOLET_QEMU_TEST_FIX")
    if gps is not None:
        import struct
        lat, lon = (float(v) for v in gps.split(","))
        if not (-90 <= lat <= 90 and -180 <= lon <= 180):
            raise ValueError("VIOLET_QEMU_TEST_FIX expects latitude,longitude in degrees")
        payload = struct.pack("<I2d", 0x47505331, lat, lon)
        for offset in range(0, len(payload), 4):
            value = int.from_bytes(payload[offset:offset + 4], "little")
            cmd += ["-device", f"loader,addr={0x49001400 + offset},data={value},data-len=4"]
    # 0x49005000: the frame doorbell's parameter word, explicitly 0 (this QEMU has no
    # second UART; only the Mac app arms it: docs/design/doorbell-frame-signaling.md).
    for address, value in [("0x49001000",1),("0x49002000",85),("0x49000000", int(watchdog)), ("0x49000010", scenario),
                           ("0x49005000", 0)]:
        cmd += ["-device", f"loader,addr={address},data={value},data-len=4"]
    return cmd

def finish(process):
    if process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()

def _saw_dirty_framebuffer(ram: Path) -> bool:
    offset = (0x7945_0000 - 0x4000_0000) + 720 * 1600 * 4
    try:
        with ram.open("rb") as mem:
            mem.seek(offset)
            magic = int.from_bytes(mem.read(4), "little")
        return magic == 0x5452_4944
    except OSError:
        return False


def _run_session(IMAGE, tmp, ram, disk, catalogs, viewer, watchdog, accel):
    with ram.open("wb") as stream:
        stream.truncate(RAM_SIZE)
    monitor_path = Path(tmp) / "power.sock"
    try:
        monitor_path.unlink()
    except FileNotFoundError:
        pass
    state_dir = IMAGE / "installed"
    selected = catalogs[0]
    last_source = 1

    with endpoint_peer() as peer:
        cmd = machine(watchdog=watchdog, disk=disk, catalogs=catalogs, peer=peer, accel=accel) + [
            "-object", f"memory-backend-file,id=ram,size=1G,mem-path={ram},share=on",
            "-machine", "memory-backend=ram", "-serial", "stdio",
            "-qmp", f"unix:{monitor_path},server=on,wait=off",
        ]
        # Open apps' TCP sockets go through the Mac (Radio serves them on the handset).
        net = NetRelay(ram)
        net.start()
        started_at = time.monotonic()
        guest = subprocess.Popen(cmd, pass_fds=(peer,), stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
        # VIOLET_EMULATOR_BUNDLE=NAME[:TITLE]=FILE.vbdl installs a bundle once
        # the system is up, as `moto-package bundle-push` does on the handset.
        bundle = os.environ.get("VIOLET_EMULATOR_BUNDLE")
        if bundle:
            import threading
            import emulator_push
            spec, path = bundle.rsplit("=", 1)
            name, _, title = spec.partition(":")
            def install():
                data = Path(path).read_bytes()
                shown = [-1]
                def progress(done, total):
                    if done * 10 // total != shown[0]:
                        shown[0] = done * 10 // total
                        print(f"emulator: installing {name}: {done >> 20} of {total >> 20} MiB", file=sys.stderr, flush=True)
                ok = emulator_push.push(ram, f"bundle/{name}\t{title}" if title else f"bundle/{name}", data, progress)
                print(f"emulator: {name} {'installed' if ok else 'refused (see the log)'}", file=sys.stderr, flush=True)
            threading.Thread(target=install, daemon=True).start()
        try:
            monitor = Monitor(monitor_path, guest)
            window = subprocess.Popen([viewer, ram], stdout=subprocess.PIPE)
            inputs = selectors.DefaultSelector()
            inputs.register(window.stdout, selectors.EVENT_READ)
            asleep = False
            waiting_for_wake = False
            presses = 0
            pending = b""

            try:
                while window.poll() is None and guest.poll() is None:
                    # The Power fixture (targets/qemu/power.rs): its command word,
                    # then the power key's level and press count, which the viewer writes.
                    with ram.open("rb") as mem:
                        mem.seek(0x09002004)
                        power = int.from_bytes(mem.read(4), "little")
                        mem.seek(0x09002048)
                        pressed = int.from_bytes(mem.read(4), "little")
                    if power == 2:
                        monitor.command("quit")
                        guest.wait(timeout=3)
                        return ("done", 0)
                    if power == 3:
                        with ram.open("r+b") as mem:
                            mem.seek(0x09002004)
                            mem.write((0).to_bytes(4, "little"))
                        monitor.command("system_reset")
                        asleep = False; waiting_for_wake = False
                        continue
                    if power == 0:
                        waiting_for_wake = False
                    # Asleep, the guest is paused until the power key is pressed
                    # again; it then sees the press and turns the screen back on.
                    if power == 1 and not asleep and not waiting_for_wake:
                        monitor.command("stop"); asleep = True; presses = pressed
                    elif asleep and pressed != presses:
                        monitor.command("cont"); asleep = False; waiting_for_wake = True
                    if inputs.select(.015):
                        pending += os.read(window.stdout.fileno(), 256)
                        while len(pending) >= 6:
                            event, pending = pending[:6], pending[6:]
                            # Touches do not reach a screen that is off.
                            if asleep:
                                continue
                            guest.stdin.write(event); guest.stdin.flush()
                    if selected:
                        with ram.open("rb") as mem:
                            mem.seek(0x09300008)
                            generation = int.from_bytes(mem.read(4), "little")
                            source = int.from_bytes(mem.read(4), "little")
                        if generation and source != last_source and source in (0, 2):
                            acknowledge_rollback(state_dir, selected.stem, source)
                            selected = catalogs[1] if source == 2 else None
                            last_source = source

                if guest.poll() is not None:
                    elapsed = time.monotonic() - started_at
                    if accel == "hvf" and elapsed < 15.0 and not _saw_dirty_framebuffer(ram):
                        return ("retry_tcg", f"QEMU exited early under HVF (status {guest.returncode})")
                    raise SystemExit(f"QEMU exited while the window was open (status {guest.returncode})")
                return ("done", window.returncode)
            finally:
                inputs.close(); monitor.close(); window.stdout.close(); finish(window)
        finally:
            if guest.stdin is not None:
                guest.stdin.close()
            finish(guest)
            net.stop()


def main(viewer, watchdog=False):
    # watchdog: the fixture's watchdog register enabled (machine), as
    # targets/qemu/test_open_apps.py checks it on CI's one boot.
    IMAGE = image_for()
    arch = arch_of()
    emulator, _ = boot_devices(IMAGE, arch)
    req_policy = (os.environ.get("VIOLET_EMULATOR_ACCEL") or "auto").strip().lower()
    initial_accel, preflight_reason = resolve_accel(emulator[0], arch, accel=req_policy)
    if preflight_reason:
        print(f"emulator: HVF unavailable ({preflight_reason}); falling back to TCG", file=sys.stderr, flush=True)

    with tempfile.TemporaryDirectory(prefix="violet-qemu-") as tmp:
        ram = Path(tmp) / "guest.ram"
        disk = IMAGE / "stopwatch.disk"
        # VIOLET_EMULATOR_DISK: another disk, of a gibibyte, for large bundles
        # (services/storage/extent.rs `qemu_apps`); the usual one is untouched.
        large = os.environ.get("VIOLET_EMULATOR_DISK")
        if large:
            disk = Path(large)
        try:
            with disk.open("xb") as stream:
                stream.truncate(1024**2)
        except FileExistsError:
            pass
        # Sectors 4096 onward hold installed apps (runtime/open/appstore.rs).
        size = 1024**3 if large else 16 * 1024**2
        if disk.stat().st_size < size:
            with disk.open("r+b") as stream:
                stream.truncate(size)
        state_dir = IMAGE / "installed"
        catalogs = launch_catalogs(state_dir)

        outcome, result = _run_session(IMAGE, tmp, ram, disk, catalogs, viewer, watchdog, initial_accel)
        if outcome == "retry_tcg" and req_policy == "auto":
            print(f"emulator: {result}; falling back to TCG", file=sys.stderr, flush=True)
            outcome, result = _run_session(IMAGE, tmp, ram, disk, catalogs, viewer, watchdog, "tcg")
        return result

if __name__=="__main__":
    signal.signal(signal.SIGTERM, lambda *_: exit(0))
    try:
        raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else ROOT/"build/sel4/viewer"))
    except KeyboardInterrupt:
        pass
