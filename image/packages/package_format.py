"""Wire formats shared with the supervisor. The factory catalog in a 64-bit
boot image holds up to 1.9375 MiB (FACTORY_LIMIT); an installed one what its
board's banks hold (catalog_limit).

A package is a VPK2 record: header[24] | image[size] | signature trailer[80]
(sign.py). inspect() checks a record's shape; given the pinned keys it also
checks the publisher signature, as the supervisor does before running it.

The header's ABI word also names the CPU architecture the image was built for
(ARCH_ABI): nothing for AArch32, so every 32-bit package is byte for byte what
it was, and 0x64 in the top byte for AArch64. The word is inside the signed
bytes, and a supervisor accepts only the exact words of its own architecture,
so a 32-bit supervisor never loads a 64-bit package nor a 64-bit one a 32-bit
package; a catalog holds packages of one architecture only.
"""

import binascii
import os
from pathlib import Path
import struct
import sys

LIMIT = 1 << 20
# The Moto G Pure's installed catalogs: its catalog banks
# (system/package-manager/catalog_volume.rs LIMIT under package_catalog) and
# the supervisor's CATALOG_LIMIT. The banks end just below the installed apps
# at 20 MiB of boot_b, so this cannot grow without moving those.
HANDSET_LIMIT = 0x170000
# QEMU's installed catalogs: 2 MiB windows (supervisor.c, tools/run.py) and
# two banks in the 4 MiB package disk.
QEMU_LIMIT = 0x1F0000
# The factory catalog of every 64-bit image. It is part of the supervisor's
# image, not of a bank, so only the root task's window bounds it (ROOT_BYTES in
# targets/qemu64/stack.py and both handsets' builds), which leaves the
# supervisor's own code, data and stack more than a MiB beside it.
FACTORY_LIMIT = 0x1F0000


def catalog_limit(target, arch=None):
    """The largest catalog the supervisor of `target` (built for `arch`) boots."""
    return {"moto": HANDSET_LIMIT, "qemu": QEMU_LIMIT}.get(target, LIMIT)


def factory_limit(target, arch=None):
    """The largest catalog built into the boot image of `target` for `arch`.
    On a handset it may be larger than catalog_limit: that image boots, but
    installing a single package (the supervisor then writes the whole set to a
    bank) is refused until the set fits one. The 32-bit images keep their
    1.5 MiB window (platform/sel4/loader/build.py)."""
    return HANDSET_LIMIT if selected_arch(arch) == "aarch32" else FACTORY_LIMIT


HEADER = 24
# "VSG1", key ID, security version, target tag, then the raw P-256 signature.
TRAILER = 80


# Services whose stack is outside their image (supervisor.c own_stack) may
# fill 0x80000 bytes, the Open Runtime (24) 0xC0000 (supervisor.c
# OPEN_WINDOW); Runtime (3) 0x38000; the rest 0x3E000.
# supervisor.c TOTAL - 1: the most records a catalog may hold (parse).
MAX_RECORDS = 31
OWN_STACK = (4, 5, 6, 7, 8, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31)


def package_window(identity):
    if identity == 3:
        return 0x38000
    if identity == 24:
        return 0xC0000
    return 0x80000 if identity in OWN_STACK else 0x3E000


# The architecture part of the ABI word: the top byte. AArch32 keeps the words
# it always had (1, 2 for Runtime, 3 or 4 for Radio); AArch64 sets 0x64.
ARCH_ABI = {"aarch32": 0, "aarch64": 0x64 << 24}
ARCH_MASK = 0xFF << 24


def selected_arch(arch=None):
    """`arch`, or the build's architecture (VIOLET_ARCH, image/packages/violet_arch.py)."""
    if arch is not None:
        if arch not in ARCH_ABI:
            raise ValueError(f"unknown architecture {arch!r}")
        return arch
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import violet_arch
    return violet_arch.selected(os.environ)


def package_abi(identity, arch="aarch32"):
    # Runtime also boots as service workers using the supervisor's mailbox ABI.
    return (2 if identity == 3 else 1) | ARCH_ABI[arch]


def touch_assets_abi(arch):
    """Moto G Pure Touch with a signed SHA-256 of its slot-owned firmware."""
    return 6 | ARCH_ABI[arch]


def radio_abi(revision, arch="aarch32"):
    """Radio's private-RAM ABIs, as mapped by the matching supervisor."""
    if revision not in (3, 4, 5):
        raise ValueError("Radio's ABI is 3, 4 or 5")
    return revision | ARCH_ABI[arch]


def package_arch(blob):
    """The architecture a record's header names, whatever the build's own is."""
    if len(blob) < HEADER:
        raise ValueError("truncated package")
    tag = struct.unpack_from("<I", blob, 4)[0] & ARCH_MASK
    for name, value in ARCH_ABI.items():
        if value == tag:
            return name
    raise ValueError("package names no known architecture")


def version(blob):
    """The security version in an inspected record's signature trailer."""
    return struct.unpack_from("<I", blob, len(blob) - TRAILER + 8)[0]


def inspect(blob, keys=None, target=None, arch=None):
    """The record's component ID once its shape (and, given keys, its signature) checks out.

    `arch` is the architecture the record must be built for: the build's own
    (VIOLET_ARCH) unless given. A record of another architecture is refused.
    """
    arch = selected_arch(arch)
    if len(blob) < HEADER + TRAILER:
        raise ValueError("truncated package")
    magic, abi, identity, code, size, crc = struct.unpack_from("<4s5I", blob)
    if magic == b"VPK1":
        raise ValueError("unsigned VPK1 package: rebuild it to get a signed VPK2")
    if magic == b"VPK2" and abi & ARCH_MASK != ARCH_ABI[arch]:
        other = next((name for name, tag in ARCH_ABI.items() if tag == abi & ARCH_MASK), "an unknown architecture")
        raise ValueError(f"unsupported package or ABI: built for {other}, not {arch}")
    if (
        magic != b"VPK2"
        or (abi != package_abi(identity, arch)
            and not (identity == 4 and abi == touch_assets_abi(arch))
            and not (identity == 7 and abi in (radio_abi(3, arch), radio_abi(4, arch)))
            and not (identity == 7 and arch == "aarch64" and abi == radio_abi(5, arch)))
        or not (1 <= identity <= 8 or 10 <= identity <= 14 or identity in (21, 22, 24, 25, 26, 27)
                # The network bridge (services/net), the Bluetooth service
                # (services/bluetooth), the file bridge (services/files), the
                # fingerprint service (services/fingerprint) and the optional GPU
                # service (services/gpu) are AArch64's alone.
                or (identity in (23, 28, 29, 30, 31) and arch == "aarch64"))
    ):
        raise ValueError("unsupported package or ABI")
    window = package_window(identity)
    if not 0 < code <= size <= window or code % 4096 or len(blob) != HEADER + size + TRAILER:
        raise ValueError("invalid segment sizes")
    if identity == 4 and abi == touch_assets_abi(arch) and size - code < 32:
        raise ValueError("Touch package missing board asset digest")
    image = blob[HEADER : HEADER + size]
    if blob[HEADER + size : HEADER + size + 4] != b"VSG1" or not version(blob):
        raise ValueError("package has no signature trailer")
    if identity == 3 and size > 0x38000:
        raise ValueError("package overlaps its process stack")
    if binascii.crc32(image) != crc:
        raise ValueError("package checksum mismatch")
    if 11 <= identity <= 14:
        title = image[-16:].rstrip(b"\0")
        if (
            size > 65512
            or size < code + 20
            or image[-20:-16] != b"APP1"
            or not title
            or any(
                chr(ch) not in "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 -" for ch in title
            )
        ):
            raise ValueError("invalid application manifest")
    if keys is not None:
        from sign import verify

        verify(blob, keys, target)
    return identity


FLOOR_IDS = 32


def floor_record(floors):
    """The floor record that ends a catalog: {component ID: version}, or b"" when empty.

    The supervisor writes one into every catalog it composes: the highest
    version seen of each component where that is above the factory's, so a
    removed component leaves its version behind (verify.rs, Floors).
    """
    if not floors:
        return b""
    if any(not 0 <= i < FLOOR_IDS or not 0 < v < 1 << 32 for i, v in floors.items()):
        raise ValueError("invalid version floor")
    return struct.pack("<4sI", b"VFL1", len(floors)) + b"".join(struct.pack("<2I", i, v) for i, v in sorted(floors.items()))


def pack(packages, floors=None, limit=LIMIT, arch=None):
    """A VCT1 catalog of `packages`, all built for `arch` (the build's own unless given)."""
    arch = selected_arch(arch)
    records = {}
    for blob in packages:
        identity = inspect(blob, arch=arch)
        if identity in records:
            raise ValueError("duplicate package identity")
        records[identity] = blob
    # supervisor.c parse() takes at most TOTAL - 1 records (identities 1-29);
    # the AArch64 handset's catalog has 16, more than the 15 services.
    if len(records) > MAX_RECORDS:
        raise ValueError("more packages than the supervisor takes")
    if not {1, 3, 4, 5} <= records.keys():
        raise ValueError("required component missing")
    for identity, floor in (floors or {}).items():
        if identity in records and version(records[identity]) < floor:
            raise ValueError("package is older than the catalog's version floor")
    body = bytearray()
    for _, blob in sorted(records.items()):
        body += blob
        body += bytes(-len(body) % 4)
    body += floor_record(floors)
    result = (
        struct.pack("<4s3I", b"VCT1", len(body), len(records), binascii.crc32(body))
        + body
    )
    if len(result) > limit:
        raise ValueError(f"catalog exceeds boot window ({len(result):#x} > {limit:#x})")
    return result


def _parse(data, limit=LIMIT, arch=None):
    arch = selected_arch(arch)
    if len(data) < 16:
        raise ValueError("truncated catalog")
    magic, size, count, crc = struct.unpack_from("<4s3I", data)
    if (
        magic != b"VCT1"
        or size + 16 != len(data)
        or len(data) > limit
        or binascii.crc32(data[16:]) != crc
    ):
        raise ValueError("invalid catalog")
    pos = 16
    blobs = {}
    for _ in range(count):
        if pos + HEADER > len(data):
            raise ValueError("truncated package header")
        length = HEADER + struct.unpack_from("<I", data, pos + 16)[0] + TRAILER
        blob = data[pos : pos + length]
        identity = inspect(blob, arch=arch)
        if identity in blobs:
            raise ValueError("duplicate component")
        blobs[identity] = blob
        pos += (length + 3) & ~3
    record = {}
    if pos != len(data):
        # Only a floor record may follow the packages.
        if len(data) - pos < 16 or data[pos : pos + 4] != b"VFL1":
            raise ValueError("invalid catalog contents")
        entries = struct.unpack_from("<I", data, pos + 4)[0]
        if not 0 < entries <= FLOOR_IDS or len(data) - pos != 8 + 8 * entries:
            raise ValueError("invalid version floor record")
        for at in range(entries):
            identity, floor = struct.unpack_from("<2I", data, pos + 8 + 8 * at)
            record[identity] = floor
        if list(record) != sorted(record) or len(record) != entries:
            raise ValueError("invalid version floor record")
    # pack() refuses bad floors and packages below them; the bytes must match exactly.
    if pack(blobs.values(), record, limit, arch) != data:
        raise ValueError("invalid catalog contents")
    return blobs, record


def unpack(data, limit=LIMIT, arch=None):
    """{component ID: record} of a catalog."""
    return _parse(data, limit, arch)[0]


def floors(data, arch=None):
    """{component ID: version} from a catalog's floor record (empty without one)."""
    return _parse(data, arch=arch)[1]
