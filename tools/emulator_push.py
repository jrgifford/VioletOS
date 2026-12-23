"""Install a bundle (or push a file) into the running AArch64 emulator.

The handset takes `moto-package bundle-push=NAME < FILE.vbdl` over USB: USB
Diagnostics fills a 64 KiB window and a control page, and the Open Runtime
appends each block (runtime/open/mod.rs `usb_installs`). In QEMU the same
window is guest memory at 0x49100000 (system/supervisor/supervisor.c, the
device table), and tools/run.py shares the guest's RAM with the Mac, so this
writes the window itself:

    word 0  commit serial (written here)
    word 1  done serial (the Open Runtime: the block was taken)
    word 2  result (0: ok)
    byte 16 file offset, byte 20 length, byte 24 the name, NUL ended
    0x1000  the block, up to 64 KiB

Names are the handset's: "bundle/NAME" or "bundle/NAME\\tTITLE" for a VBDL1
bundle (an empty block at the end commits it), "data/REL" for a file in
/data.
"""
import mmap
import struct
import sys
import time

WINDOW = 0x49100000 - 0x40000000
BLOCK = 65536


def _wait(m, serial, timeout):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        done, result = struct.unpack("<II", m[4:12])
        if done == serial:
            return result == 0
        time.sleep(0.002)
    raise TimeoutError("the Open Runtime did not take the block")


def push_memory(m, name, data, progress=None, first_timeout=600):
    """Push through a slice-addressable install mailbox (mmap or Windows QEMU RAM)."""
    encoded = name.encode()
    if not encoded or len(encoded) >= 192:
        raise ValueError("invalid install name")
    offset = 0
    blocks = [data[i:i + BLOCK] for i in range(0, len(data), BLOCK)]
    blocks.append(b"")  # EOF commits the file
    for n, block in enumerate(blocks):
        timeout = first_timeout if n == 0 else 60
        deadline = time.monotonic() + timeout
        while True:
            serial, acknowledged = struct.unpack("<II", m[0:8])
            if serial == acknowledged:
                break
            if time.monotonic() >= deadline:
                raise TimeoutError("guest install mailbox is busy")
            time.sleep(0.002)
        if block:
            m[0x1000:0x1000 + len(block)] = block
        header = struct.pack("<II", offset, len(block)) + encoded + b"\0"
        m[16:216] = header.ljust(200, b"\0")
        # Publish the serial after the header and payload; on Windows remote
        # process writes are synchronous (the memory adapter's flush is a no-op).
        m.flush()
        time.sleep(.001)
        serial = (serial + 1) & 0xFFFFFFFF
        m[0:4] = struct.pack("<I", serial)
        if not _wait(m, serial, timeout):
            return False
        offset += len(block)
        if progress:
            progress(offset, len(data))
    return True


def push(ram_path, name, data, progress=None, first_timeout=600):
    """Send `data` (bytes) under `name`, block by block. True on success."""
    with open(ram_path, "r+b") as f:
        with mmap.mmap(f.fileno(), 0x11000, offset=WINDOW) as m:
            return push_memory(m, name, data, progress, first_timeout)


def main():
    if len(sys.argv) != 4:
        sys.exit("usage: emulator_push.py GUEST_RAM NAME FILE  (NAME: bundle/APP[\\tTITLE] or data/REL)")
    ram, name, path = sys.argv[1:]
    data = open(path, "rb").read()
    ok = push(ram, name.replace("\\t", "\t"), data,
              lambda done, total: print(f"\r{done >> 20} of {total >> 20} MiB", end="", file=sys.stderr))
    print("\ninstalled" if ok else "\nrefused (see the open log)", file=sys.stderr)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
