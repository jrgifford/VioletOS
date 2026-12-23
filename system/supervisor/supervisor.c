// Initial task. Child images have independent code, data, stack and CSpaces.
// Only this process holds untyped memory, child TCBs and their address spaces.
#include "../../platform/sel4/board/memory.h"
#include "tasks.h"
#include "mcs.h"
#include "service_core.h"
#include <stddef.h>

#if VM_AARCH64 && defined(VIOLET_MOTO)
// The handset supervisor on AArch64 (targets/moto-g-pure/build64.py): its
// 1 MiB windows are SECTION_PAGES consecutive 4 KiB frames (AArch64 has no
// 1 MiB or 64 KiB frame) and the loader's handoff page is mapped at the same
// address it has on AArch32. The secure-monitor calls (ellis_smc) go to the
// same kernel extension (kernel/sel4/aarch64/ellis-wifi.patch). Camera's 4 MiB
// frame window is two 2 MiB frames there, in its slots 8-9 (camera_frames).
#endif

seL4_IPCBuffer *__sel4_ipc_buffer;
char __sel4_print_error;
extern const unsigned char builtin_catalog[], builtin_catalog_end[];
extern const struct package recovery_manager;
// size_t, as platform/sel4/loader/strings.c defines them: on AArch64 a
// 32-bit length would leave the upper half of the register undefined.
extern int memcmp(const void *, const void *, size_t);
extern void *memset(void *, int, size_t);
extern void *memcpy(void *, const void *, size_t);
enum {
  BASE = 0x100000,
  PAGE = 4096,
  SCRATCH = 0x03000000,
  CAP_BITS = 5, // 32 slots: REPLY_SLOT is 31
  FAULT_SLOT = 15
};
enum {
  LAUNCHER = 1,
  WATCH,
  RUNTIME,
  TOUCH,
  DISPLAY,
  STORAGE,
  RADIO,
  POWER,
  PACKAGES,
  WIFI,
  COUNT = 15
};
enum { GET = 2, EXECUTE = 3, OPEN = 4, QUIT = 10, INVENTORY = 11 };
struct package {
  unsigned magic, abi, id, code, size, crc;
  unsigned char bytes[];
};
struct archive {
  unsigned magic, size, count, crc;
  unsigned char bytes[];
};
struct process {
  struct task task;
  const struct package *package;
  seL4_CPtr ep, frames[64];
  bool running;
};
// Audio follows USB Diagnostics so app and service identities keep their values.
// QEMU has no USB Diagnostics process; its slot stays empty there.
// The Open Runtime (24) hosts Linux-ABI apps from /apps. 23 is the Bluetooth service (BT).
// Camera (25) serves the image sensors to the Open Runtime.
enum { FIRST_WORKER = COUNT, USB_DIAG = COUNT + 6, AUDIO = COUNT + 7, OPEN_RT = COUNT + 9,
       CAMERA = COUNT + 10,
       USB_TRANSFER_BADGE = 14, TOTAL = CAMERA + 7, LANE_BASE = 0x07400000,
       RUNTIME_AUDIO_SLOT = 2, AUDIO_POWER_SLOT = 6, CAMERA_POWER_SLOT = 6,
       // Badges 16 and up mean faults, so Audio's and Camera's supervisor
       // requests use app identities that never hold the lifecycle endpoint.
       AUDIO_LIFE_BADGE = 12, AUDIO_PLATFORM = 0x4071,
       CAMERA_LIFE_BADGE = 13, CAMERA_PLATFORM = 0x4043 };
// The Sentinel (26, system/sentinel/) decides the Open Runtime's capability
// policy in an address space of its own. It gets the receive side of one
// endpoint, which only the Open Runtime can call (slot OPEN_SLOT_SENTINEL
// there), 64 KiB of private heap, and two windows shared with the Open
// Runtime: requests (the runtime writes, the Sentinel reads) and replies (the
// Sentinel writes, the runtime reads). No device but, on QEMU, the root key
// blob's page read-only (its sealing key), and no other endpoint. A catalog
// with an Open Runtime and no Sentinel is refused (parse).
enum { SENTINEL = CAMERA + 1, OPEN_SLOT_SENTINEL = 9, SENTINEL_HEAP = 0x02800000,
       SENTINEL_HEAP_BYTES = 0x10000, SENTINEL_WINDOW_PAGES = 2,
       SENTINEL_REQUEST = 0x09300000, SENTINEL_REPLY = 0x09310000,
       OPEN_SENTINEL_REQUEST = 0x09140000, OPEN_SENTINEL_REPLY = 0x09148000 };
enum { SENTINEL_ROOT_KEY = 0x09320000 };
// The process manager (27, system/procmgr/) holds open apps' memory: the
// pool, the ASID pool and the kernel memory their page directories, CNodes
// and threads are made from. The Open Runtime holds none of it and asks over
// one endpoint (its slot OPEN_SLOT_PROCMGR), with a 64 KiB window both map and
// a status page only the process manager writes. The process manager also
// gets the Open Runtime's fault endpoint (app threads fault to badged copies),
// its CSpace (for the runtime's copies of app threads) and its VSpace (where
// it maps the runtime's heap, image and the apps' screen surfaces). A catalog
// with an Open Runtime and no process manager is refused (parse).
enum { PROCMGR = SENTINEL + 1, OPEN_SLOT_PROCMGR = 18, OPEN_SLOT_FAULT_EP = 8,
       PM_SLOT_CNODE = 3, PM_SLOT_PD = 4, PM_SLOT_ASID = 5, PM_SLOT_KERNEL = 6, PM_SLOT_AUTHORITY = 7,
       PM_SLOT_FAULT_EP = 8, PM_SLOT_RT_CNODE = 9, PM_SLOT_RT_PD = 10, PM_SLOT_FILES_PD = 11,
       PM_SLOT_TABLES = 12,
       // Extra app-slice untypeds on Fogona (32 + 16 + 16 MiB beside PM_SLOT_KERNEL's 64 MiB = 32 x 4 MiB).
       // Note: slot 15 is FAULT_SLOT (occupied by prepare_process), so KERNEL4 uses free slot 24.
       PM_SLOT_KERNEL2 = 13, PM_SLOT_KERNEL3 = 14, PM_SLOT_KERNEL4 = 24,
       // The pool's untypeds, one slot each (procmgr sys.rs SLOT_POOL): the
       // 64-bit handset's 21 (moto_pool.h) from 32, clear of its reply slot 31.
#if defined(VIOLET_MOTO) && VM_AARCH64
       PM_SLOT_POOL = 32,
#else
       PM_SLOT_POOL = 16,
#endif
       PM_WINDOW = 0x09300000, PM_STATUS = 0x09310000, OPEN_PM_WINDOW = 0x09180000,
       OPEN_PM_STATUS = 0x09170000, PM_WINDOW_PAGES = 16,
       // The process manager's status page, read here too (AArch64): a panic
       // there leaves its stack's return addresses at word PM_PANIC
       // (system/procmgr/proto.rs ST_PANIC, PANIC_MAGIC), kept as the last fault.
       // In QEMU at 0x0e000000: 0x09600000-0x09800000 is a catalog window there.
#ifdef VIOLET_QEMU
       PM_STATUS_VIEW = 0x0e000000,
#else
       PM_STATUS_VIEW = 0x09740000,
#endif
       PM_PANIC = 9, PM_PANIC_MAGIC = 0x434e4150,
       // The Open Runtime's own kernel objects: its endpoints, Reply objects
       // and threads (the apps' are the process manager's).
       OPEN_OWN_KERNEL_BITS = 20 };
_Static_assert(PM_SLOT_TABLES != FAULT_SLOT && PM_SLOT_KERNEL2 != FAULT_SLOT &&
                   PM_SLOT_KERNEL3 != FAULT_SLOT && PM_SLOT_KERNEL4 != FAULT_SLOT,
               "procmgr untyped slots must not collide with FAULT_SLOT");
// The network bridge (28, services/net/), AArch64 only: open apps' sockets
// and the phone's resolver. It maps the pages Radio (on QEMU the emulator's
// host relay) serves sockets through, at 0x09400000 as the Open Runtime did,
// and the Open Runtime, which forwards its apps' calls over one endpoint
// (its slot OPEN_SLOT_NET) and a 64 KiB window, no longer maps them: only
// the Bluetooth pages between them stay the Open Runtime's. It gets 1 MiB of
// private heap (the resolver's whole table and one request; process.rs; on
// the handset from a spare untyped, spare_heap_pages) and
// no other capability. A fault in it restarts it alone (net_warm_restart).
// An AArch64 catalog with an Open Runtime and no bridge is refused (parse);
// the 32-bit Open Runtime keeps its sockets itself and its catalog has no bridge.
// The open apps' socket region (runtime/open/net.rs): wider rings on the
// AArch64 handsets (see where they are mapped; fogona_supervisor.h's rows).
#ifdef VIOLET_FOGONA
#define NET_EXTENT 0xa43000u
#elif defined(VIOLET_MOTO) && VM_AARCH64
#define NET_EXTENT 0x24d000u
#else
#define NET_EXTENT 0xd0000u
#endif
enum { NET = PROCMGR + 1, OPEN_SLOT_NET = 17, NET_HEAP = 0x02800000, NET_HEAP_BYTES = 0x100000,
       NET_WINDOW = 0x09300000, OPEN_NET_WINDOW = 0x09190000, NET_WINDOW_PAGES = 16,
       NET_PAGES = 0x09400000, NET_PAGES_END = 0x09400000 + NET_EXTENT, NET_BT = 0x09440000, NET_BT_END = 0x09443000 };
// The Bluetooth service (23, services/bluetooth/process.rs), AArch64 only:
// the HCI multiplexer and the Bluetooth host. It maps the two HCI pages
// Radio serves the controller through (on QEMU plain memory: no
// controller), at BT_HCI as the Open Runtime did, and the Open Runtime,
// which forwards its apps' /dev/violet/hci and /dev/violet/bluetooth calls
// over one endpoint (its slot OPEN_SLOT_BT) and a 64 KiB window, maps
// neither. It holds a Display capability of its own, badged BT, for the
// pairing prompt (Display answers it and not the Open Runtime), 960 KiB of
// private heap and a 64 KiB stack (BearSSL's P-256): one 1 MiB section, on
// the handset from a spare untyped (spare_heap_pages), so nothing of it
// comes from the shared one; a page Storage writes its bond store's
// sealing key into (BT_SEAL_KEY, read-only); and no other capability. A fault in it
// restarts it alone (bt_warm_restart). An AArch64 catalog with an Open
// Runtime and no Bluetooth service is refused (parse); the 32-bit Open
// Runtime keeps the host itself and its catalog has no such package.
enum { BT = COUNT + 8, OPEN_SLOT_BT = 19, BT_SLOT_DISPLAY = 2, BT_SLOT_TCB = 12, BT_HEAP = 0x02800000, BT_HEAP_BYTES = 0xf0000,
       BT_WINDOW = 0x09300000, OPEN_BT_WINDOW = 0x091a0000, BT_WINDOW_PAGES = 16, BT_STACK_PAGES = 16,
       BT_HCI = 0x09440000, BT_HCI_END = 0x09442000, BT_SEAL_KEY = 0x09320000, STORAGE_BT_KEY = 0x0d330000 };
// The file bridge (29, services/files/), AArch64 only: open apps' /data and
// its write-back to Storage. It maps Storage's 64 KiB window (the installed
// apps' extent and /data's requests: at 0x0d300000 in Storage, here at
// FILES_STORAGE_WINDOW) instead of the Open Runtime, and holds a Runtime
// endpoint under its own badge (FILES_RUNTIME_BADGE), on which Runtime
// serves Storage's lane (APPSTORE) and nothing else, and refuses that lane
// to the Open Runtime when the bridge runs. The Open Runtime forwards its
// apps' file calls under /data over one endpoint (its slot OPEN_SLOT_FILES)
// and a 64 KiB window, and holds no Storage capability. The process manager
// maps the bridge's heap from the pool (runtime/open/pages.rs
// FILES_HEAP_PAGES), so it gets the bridge's VSpace (PM_SLOT_FILES_PD). A
// fault in it restarts it alone (files_warm_restart). An AArch64 catalog
// with an Open Runtime and no file bridge is refused (parse); the 32-bit
// Open Runtime keeps /data itself and its catalog has no bridge.
enum { FILES = NET + 1, OPEN_SLOT_FILES = 27, FILES_SLOT_RUNTIME = 2, FILES_SLOT_TCB = 12, FILES_RUNTIME_BADGE = 3,
       FILES_WINDOW = 0x09300000, FILES_STORAGE_WINDOW = 0x09310000, OPEN_FILES_WINDOW = 0x091b0000,
       FILES_WINDOW_PAGES = 16 };
// Isolated Fingerprint service (30, services/fingerprint/), AArch64 Fogona only:
// owns FPC1520 TLMM GPIOs + uncached SHMBridge + badged QSEECOM SMC caps, persists
// its TZ-encrypted template DB privately to Storage (/.fp.db) on a dedicated 64 KiB
// window, and publishes status/events to Open Runtime & Supervisor USB diagnostics.
enum { FINGERPRINT = FILES + 1, FP_SLOT_STORAGE = 5,
       FP_CMD_VA = 0x09300000, FP_STORAGE_VA = 0x09310000, FP_STATE_VA = 0x09320000,
       STORAGE_FP_WINDOW = 0x0d350000,
       OPEN_FP_STATE_VA = 0x09121000, OPEN_FP_CMD_VA = 0x091c0000,
       DISPLAY_FP_STATE_VA = 0x09813000 };
// Optional EL0 GPU service (31, services/gpu/), AArch64 only when built with
// a GPU backend (Fogona --gpu-firmware). Owns GPU MMIO, SMMU CB0, and the
// 48 MiB GPU DRAM window; Open Runtime talks to it over OPEN_SLOT_GPU + a
// 64 KiB shared window for /dev/dri/renderD128 (drm/msm).
enum { GPU = FINGERPRINT + 1, OPEN_SLOT_GPU = 28, GPU_SLOT_IRQ = 2,
       GPU_SLOT_NOTE = 3,
       GPU_IRQ_GIC = 209, GPU_IRQ_BADGE = 1u << 24,
       GPU_OPEN_WINDOW = 0x09300000, OPEN_GPU_WINDOW = 0x091d0000,
       GPU_OPEN_PAGES = 16, GPU_MMIO_VA = 0x0a000000, GPU_DRAM_VA = 0x10000000 };
// The launcher, watchdog, Runtime and catalog apps end below their two-page
// stack at 0x13e000. The Open Runtime's stack is at OPEN_STACK_TOP instead, so
// its image may run on up to 0x1c0000 (768 KiB), still below its IPC buffer
// at 0x200000; nothing else of it is mapped there. The services (own_stack)
// keep their stacks out of the image too, and get 512 KiB (SERVICE_WINDOW,
// also the most a USB upload may be: only Radio and USB Diagnostics are
// uploaded, never the Open Runtime).
enum { OPEN_WINDOW = 0xc0000, SERVICE_WINDOW = 0x80000 };
// Display's capabilities beside its endpoint (services/display/process.rs),
// and the badge Touch's signal reaches it with (handset). Display's thread
// has a notification of its own bound to it: the timekeeper's deadlines and
// Touch's signal end its receive, so the trusted UI's idle lock, passcode
// check and touches under an overlay do not wait for the Open Runtime.
enum { DISPLAY_SLOT_TOUCH = 4, DISPLAY_SLOT_STORAGE = 5, DISPLAY_SLOT_VSPACE = 6, DISPLAY_SLOT_OPEN_WAKE = 7,
       DISPLAY_SLOT_FRAME_IRQ = 8, DISPLAY_SLOT_GPU = 9,
       DISPLAY_FRAME_BADGE = 1u << 25, DISPLAY_TOUCH_BADGE = 1u << 26 };
static seL4_CPtr display_note;
// The Open Runtime's CSpace and the capabilities the supervisor places in it.
// Runtime knows it as client 9, an identity no catalog app uses.
// PROCMGR_BITS, the process manager's CSpace: a slot for each 4 KiB page of
// the pool and one more for each page an app has mapped
// (runtime/open/pages.rs POOL_CNODE_BITS, which must agree): 2^18 for the
// emulator's 384 MiB pool (a 4 MiB table, 8 MiB on AArch64, whose slots are
// 32 bytes), 2^17 for the 32-bit handset's 256 MiB (2 MiB), 2^20 for the
// 64-bit Moto G Pure's 2 GiB (32 MiB, from the kernel's RAM at 0x80000000,
// platform/sel4/board/moto_pool.h), and 2^20 for Fogona's 2 GiB (32 MiB, from
// 0xc2000000, targets/moto-g-play-2024/board.dts). OPEN_BITS, the Open
// Runtime's own: 2^14 (pages.rs RUNTIME_CNODE_BITS), no pool page in it.
#if defined(VIOLET_QEMU) && !defined(VIOLET_FOGONA)
enum { PROCMGR_BITS = 18 };
#elif !VM_AARCH64
enum { PROCMGR_BITS = 17 };
#elif defined(VIOLET_MOTO)
enum { PROCMGR_BITS = 20 };
#else
enum { PROCMGR_BITS = 20 };
#endif
enum { OPEN_BITS = 14 };
// The Open Runtime's stack: 32 pages (128 KiB) under OPEN_STACK_TOP. With 16 it overflowed by
// 880 bytes while unpacking an app (open::process::inflate) once main's sockets and data
// changes met the open/close motion's frames (3 December), and on Fogona 32 app slots
// enlarge the Runtime built in boot() before Box::new; nothing else of it is mapped below.
enum { OPEN_STACK_PAGES = 32 };
enum { OPEN_RUNTIME_BADGE = 9, OPEN_STACK_TOP = 0x02c00000,
       OPEN_SLOT_RUNTIME = 2, OPEN_SLOT_CNODE = 3, OPEN_SLOT_PD = 4, OPEN_SLOT_ASID = 5,
       OPEN_SLOT_KERNEL = 6, OPEN_SLOT_AUTHORITY = 7, OPEN_SLOT_TIMER = 10, OPEN_SLOT_WAKE = 11,
       OPEN_SLOT_SCHED_CONTROL = 13, OPEN_SLOT_SCHED_CORES = 20,
       OPEN_SLOT_POOL = 16,
       // Display's endpoint (system/compositor/server.rs), badged OPEN_RT.
       OPEN_SLOT_DISPLAY = 14,
       // The Open Runtime's priority while it waits for events (it starts at the
       // 100 every process runs at), and the badge its timer signals with.
#ifdef VIOLET_FOGONA
       OPEN_EVENT_PRIORITY = 150, OPEN_TIMER_BADGE = 1u << 27, OPEN_TIMER_IRQ = 18 };
#else
       OPEN_EVENT_PRIORITY = 150, OPEN_TIMER_BADGE = 1u << 27, OPEN_TIMER_IRQ = 30 };
#endif
// Each resident app needs 512 KiB, with room left over for shared runtime
// objects: 8 MiB holds the Open Runtime's twelve app slices (runtime/open/mod.rs
// MAX_APPS) on both boards. The Open Runtime carves as many as it is given, so
// a phone without a spare 8 MiB untyped gets 4 MiB and seven apps instead.
// The 64-bit handsets (Moto G Pure and Fogona): 64 MiB, twelve 4 MiB slices
// (an app's page tables for up to about 2 GiB, system/procmgr/process.rs
// APP_KERNEL_BITS) after the process manager's own tables for the 2 GiB pool
// (about 4 MiB). Fogona gets separate table memory and up to 32 app slices
// from four untypeds. 64-bit QEMU uses the 64 MiB at 0x70000000.
#if VM_AARCH64
enum { OPEN_KERNEL_BITS = 26 };
#else
enum { OPEN_KERNEL_BITS = 23 };
#endif
// The supervisor's own Reply object (MCS), for answering on `life`.
static seL4_CPtr root_reply;
#ifdef CONFIG_KERNEL_MCS
// Every thread runs on a scheduling context of its own: by default a full
// 10 ms budget every 10 ms, which is round robin with the 10 ms timeslice the
// kernel used before MCS. The Open Runtime gives app threads other budgets.
enum { ROUND_ROBIN_US = 10000 };
// On `core`: a scheduling context configured through that core's
// SchedControl runs its thread there.
static void give_time_on(seL4_CPtr tcb, unsigned priority, seL4_CPtr fault_ep, unsigned core) {
  seL4_CPtr sc = allocate(ram, seL4_SchedContextObject, seL4_MinSchedContextBits);
  check(seL4_SchedControl_ConfigureFlags(boot->schedcontrol.start + core, sc, ROUND_ROBIN_US, ROUND_ROBIN_US, 0, 0, 0));
  check(seL4_TCB_SetSchedParams(tcb, seL4_CapInitThreadTCB, 0, priority, sc, fault_ep));
}
static void give_time(seL4_CPtr tcb, unsigned priority, seL4_CPtr fault_ep) {
  give_time_on(tcb, priority, fault_ep, 0);
}
#endif
// The Open Runtime's timer interrupt handler and Touch's (handset), deleted
// before the system is rebuilt.
static seL4_CPtr open_timer_handler, touch_irq_handler, gpu_irq_handler;
// The supervisor's heartbeat, in the last word of Touch's ring page (mapped
// here at 0x0970a000 while it exists): counted on every health tick, and
// Touch kicks the SoC watchdog only while it moves (platform/sel4/include/
// watchdog_gate.h). A loop that stops (blocked in a call, in stop(), or kept
// off core 0) then ends in a reset, not a phone that answers nothing.
#ifdef VIOLET_MOTO
enum { TOUCH_RING_VA = 0x0970a000, TOUCH_HEARTBEAT = 1023 };
static volatile unsigned *touch_heartbeat;
static unsigned heartbeat;
#endif
#ifdef VIOLET_FOGONA
enum { TOUCH_GIC_IRQ = 259, TOUCH_INJECT_BADGE = 1u << 21, TOUCH_EVENT_PRIORITY = 151 };
#elif defined(VIOLET_QEMU) && !defined(VIOLET_FOGONA) && VM_AARCH64 && !defined(VIOLET_TEST_ISOLATION)
enum { TOUCH_GIC_IRQ = 33, TOUCH_EVENT_PRIORITY = 151, TOUCH_RING_VA = 0x0c0e0000 };
#else
enum { TOUCH_GIC_IRQ = 203, TOUCH_EVENT_PRIORITY = OPEN_EVENT_PRIORITY };
#endif
enum { TOUCH_IRQ_BADGE = 1u << 20, OPEN_TOUCH_BADGE = 1u << 26,
       OPEN_SHM_BADGE = 1u << 25,
       TOUCH_SLOT_IRQ = 9, TOUCH_SLOT_OPEN = 10, TOUCH_SLOT_TCB = 11,
       TOUCH_SLOT_SHM_WAKE = 12 };
static struct process procs[TOTAL];
// Whether Storage takes requests yet: a page Storage writes STORAGE_SERVING
// into when it reaches its request loop (services/storage/storage.rs
// READY_PAGE, at STORAGE_READY there), mapped read-only here at
// STORAGE_READY_VA. Before that loop Storage can be busy for minutes: on
// the handset's first boot after userdata is claimed (moto-flash
// --take-userdata) it copies the installed apps from boot_b to userdata,
// 12 MiB at single-sector speed, and makes the data volume. A call from this
// loop then would wait all that time, the heartbeat would stop and the
// watchdog's gate would reset the phone before the copy ends, every boot.
// So every call here goes through storage_call, which makes none until
// Storage serves.
enum { STORAGE_READY = 0x0d340000, STORAGE_READY_VA = 0x07480000, STORAGE_SERVING = 0x56524553 /* "SERV" */ };
static volatile const unsigned *storage_ready;
static bool storage_serving(void) { return storage_ready && *storage_ready == STORAGE_SERVING; }
// seL4_Call to Storage with `words` message registers (set by the caller),
// or, while Storage does not serve yet, an empty answer (length 0) at once,
// which every caller takes as a failure.
// The watch words (platform/sel4/include/watch.h), AArch64 handset only:
// the page at WATCH_PA (one frame of Radio's firmware window, watch_frame),
// mapped here at WATCH_ROOT_VA (watch_root) and into every process
// watch_map could map it into (watch_mask, by identity), which are started
// with WATCH_MAGIC in x2. The supervisor's own notes are slot 0's.
#if defined(VIOLET_MOTO) && VM_AARCH64
#include "watch.h"
static seL4_CPtr watch_frame;
static volatile unsigned *watch_root;
static unsigned watch_mask;
static unsigned watch_ms(void) {
  unsigned per_ms = vm_counter_frequency() / 1000;
  return per_ms ? (unsigned)(vm_counter() / per_ms) : 0;
}
static void watch_self(unsigned kind, unsigned arg, unsigned detail) {
  volatile unsigned *w = watch_root;
  if (w) watch_store(w, 0, kind, arg, watch_ms(), detail);
}
#else
static void watch_self(unsigned kind, unsigned arg, unsigned detail) { (void)kind; (void)arg; (void)detail; }
enum { WATCH_WAIT = 1, WATCH_SERVE = 2, WATCH_CALL = 3, WATCH_BACK = 4 };
#endif
static seL4_MessageInfo_t storage_call(unsigned words) {
  if (!storage_serving()) return seL4_MessageInfo_new(0, 0, 0, 0);
  watch_self(WATCH_CALL, STORAGE, seL4_GetMR(0) << 24 | (seL4_GetMR(1) & 0xffff) << 8);
  seL4_MessageInfo_t answer = seL4_Call(procs[STORAGE].ep, seL4_MessageInfo_new(0, 0, 0, words));
  watch_self(WATCH_BACK, STORAGE, 0);
  return answer;
}
static seL4_CPtr life, scratch_slot;
static volatile unsigned *report;
static unsigned generation, source;
unsigned crc32(const unsigned char *b, unsigned n) {
  unsigned v = ~0u;
  while (n--) {
    v ^= *b++;
    for (unsigned j = 0; j < 8; j++)
      v = (v >> 1) ^ ((0 - (v & 1)) & 0xedb88320);
  }
  return ~v;
}
// Every package is a VPK2 record: header, image, then an 80-byte signature
// trailer (image/packages/sign.py). package_verify (system/package-manager/
// verify.rs) returns the record's security version, or 0 unless a key pinned
// in this image signed its header, image and version. Unsigned packages do
// not run: there is no fallback. The floors refuse older signed packages.
enum { SIGNATURE = 80, FLOOR_RECORD = 8 + 8 * 32 };
extern unsigned package_verify(const void *package, unsigned limit);
extern void package_floor_factory(unsigned id, unsigned version);
extern void package_floor_begin(void);
extern void package_floor_ran(unsigned id, unsigned version);
extern bool package_floor_boots(unsigned id, unsigned version);
extern bool package_floor_installs(unsigned id, unsigned version);
// A catalog this supervisor wrote may end with a floor record: the highest
// version seen of each component, so removal and a reboot do not forget it.
extern unsigned package_floor_record_floor(const unsigned char *record, unsigned bytes, unsigned id);
extern void package_floor_load(const unsigned char *record, unsigned bytes);
extern unsigned package_floor_record(unsigned char *out, unsigned room, unsigned id, unsigned version);
// A fault rejects an installed catalog only during its trial: from its commit
// until it has run healthy for the health period (verify.rs, Trial).
extern void package_trial_installed(void);
extern void package_trial_healthy(void);
extern bool package_trial_fault_rejects(void);
// Full-system updates (system/package-manager/ota.rs, verify.rs): a signed
// manifest for the image Storage wrote and read back in the inactive slot.
extern unsigned ota_verify(const unsigned char *manifest, unsigned slot_sectors, const unsigned char *digest,
                           unsigned *sectors, unsigned *why);
// The same for a manifest with key ID 3, all 512 bytes of it: it carries its
// own key, and is good only when `approved` (or null) is its approval.
extern unsigned ota_verify_owner(const unsigned char *manifest, unsigned slot_sectors, const unsigned char *digest,
                                 const unsigned char *approved, unsigned *sectors, unsigned *why);
extern unsigned ota_system_version(void);
// When to ask Storage to mark the running slot successful (ota.rs, Mark):
// only after a healthy period since the last (re)start, retried until it works.
extern void ota_mark_restart(void);
extern bool ota_mark_due(bool healthy, unsigned now);
extern void ota_mark_result(bool ok, unsigned now, unsigned second);
extern void ota_mark_hold(void);
// The floor record of the catalog parse() accepted last.
static const unsigned char *catalog_floors;
static unsigned catalog_floor_bytes;
// Only for a package valid_package has accepted.
static unsigned package_version(const struct package *p) {
  unsigned version;
  memcpy(&version, p->bytes + p->size + 8, 4);
  return version;
}

// Services whose stack is kept out of their image (stack_top), so their
// package may fill SERVICE_WINDOW. Everyone else keeps the 0x3e000 window
// below the stack at 0x13e000 (Runtime: 0x38000, under its larger stack).
static bool own_stack(unsigned id) {
  return id == TOUCH || id == DISPLAY || id == STORAGE || id == RADIO || id == POWER ||
         id == USB_DIAG || id == AUDIO || id == CAMERA || id == SENTINEL || id == PROCMGR || id == NET || id == BT || id == FILES || id == FINGERPRINT || id == GPU;
}
static unsigned package_window(unsigned id) {
  return id == RUNTIME ? 0x38000 : id == OPEN_RT ? OPEN_WINDOW : own_stack(id) ? SERVICE_WINDOW : 0x3e000;
}
// A package's signed ABI word names its architecture in the top byte
// (image/packages/package_format.py ARCH_ABI): none for AArch32, 0x64 for
// AArch64. Only exact words of this supervisor's own architecture are accepted.
#define ABI_ARCH (VM_AARCH64 ? 0x64000000u : 0u)
#ifdef VIOLET_MOTO
extern const unsigned char touch_assets[], touch_assets_end[];
extern void package_sha256(const unsigned char *, size_t, unsigned char *);
enum { TOUCH_ASSET_VA = 0x180000, TOUCH_ASSET_ABI = 6 | ABI_ARCH };

static bool touch_assets_match(const struct package *p) {
  static bool hashed;
  static unsigned char digest[32];
  size_t bytes = (uintptr_t)touch_assets_end - (uintptr_t)touch_assets;
  if (!bytes || bytes > IPC_BUFFER - TOUCH_ASSET_VA || p->size - p->code < sizeof(digest))
    return false;
  if (!hashed) {
    package_sha256(touch_assets, bytes, digest);
    hashed = true;
  }
  return !memcmp(digest, p->bytes + p->size - sizeof(digest), sizeof(digest));
}
#endif
static bool valid_package(const struct package *p, unsigned limit) {
  if (limit < sizeof(*p) + SIGNATURE) return false;
  bool abi_ok=p->abi==((p->id==RUNTIME ? 2u : 1u) | ABI_ARCH);
#ifdef VIOLET_MOTO
  if (p->id == TOUCH && p->abi == TOUCH_ASSET_ABI) abi_ok = true;
  // The handset's Radio: ABI 3 has 128 KiB of private RAM, ABI 4 has 192 KiB.
  if (p->id==RADIO && (p->abi==(3|ABI_ARCH) || p->abi==(4|ABI_ARCH))) abi_ok=true;
#endif
#ifdef FOGONA_WLAN_LOADER
  if (p->id == RADIO && p->abi == (5 | ABI_ARCH)) abi_ok = true;
#endif
  bool allowed_id = p->id < COUNT || p->id == AUDIO || p->id == OPEN_RT || p->id == CAMERA;
  allowed_id |= p->id == SENTINEL || p->id == PROCMGR || (VM_AARCH64 && (p->id == NET || p->id == BT || p->id == FILES || p->id == FINGERPRINT || p->id == GPU));
#ifdef VIOLET_MOTO
  allowed_id |= p->id == USB_DIAG;
#endif
  if (p->magic != 0x324b5056 ||
      !abi_ok || !p->id || p->id == PACKAGES ||
      !allowed_id || !p->code || p->code % PAGE || p->size < p->code ||
      p->size > limit - sizeof(*p) - SIGNATURE ||
      p->size > package_window(p->id))
    return false;
#ifdef VIOLET_MOTO
  if (p->id == TOUCH && p->abi == TOUCH_ASSET_ABI && !touch_assets_match(p))
    return false;
#endif
  if (p->id >= 11 && p->id < COUNT) {
    if (p->size > 65512 || p->size < p->code + 20 ||
        memcmp(p->bytes + p->size - 20, "APP1", 4))
      return false;
    const unsigned char *name = p->bytes + p->size - 16;
    bool ended = false;
    if (!name[0])
      return false;
    for (unsigned i = 0; i < 16; i++) {
      unsigned c = name[i];
      if (!c)
        ended = true;
      else if (ended || !((c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') ||
                          c == ' ' || c == '-'))
        return false;
    }
  }
  return crc32(p->bytes, p->size) == p->crc &&
         package_verify(p, sizeof(*p) + p->size + SIGNATURE) != 0;
}
static bool parse(const struct archive *a, unsigned limit) {
  if (a->magic != 0x31544356 || limit < 16 || a->size > limit - 16 ||
      a->count >= TOTAL || crc32(a->bytes, a->size) != a->crc)
    return false;
  const struct package *found[TOTAL] = {0};
  unsigned pos = 0;
  for (unsigned i = 0; i < a->count; i++) {
    if (a->size - pos < sizeof(struct package))
      return false;
    const struct package *p = (const void *)(a->bytes + pos);
    if (!valid_package(p, a->size - pos) || found[p->id])
      return false;
    // The boot image's own catalog sets each version floor; any other catalog must meet it.
    if ((const void *)a == (const void *)builtin_catalog)
      package_floor_factory(p->id, package_version(p));
    else if (!package_floor_boots(p->id, package_version(p)))
      return false;
    pos += (sizeof(*p) + p->size + SIGNATURE + 3) & ~3u;
    if (pos > a->size)
      return false;
    found[p->id] = p;
  }
#ifdef VIOLET_MOTO
  if (!found[STORAGE] || !found[RADIO] || !found[POWER]) return false;
#endif
  // Only a well-formed floor record may follow the packages, never in the
  // boot image's own catalog, and no package may be below its own catalog's floor.
  const unsigned char *floors = a->bytes + pos;
  unsigned floor_bytes = a->size - pos;
  if (floor_bytes) {
    if ((const void *)a == (const void *)builtin_catalog ||
        package_floor_record_floor(floors, floor_bytes, 0) == ~0u)
      return false;
    for (unsigned i = 1; i < TOTAL; i++)
      if (found[i] && package_version(found[i]) < package_floor_record_floor(floors, floor_bytes, i))
        return false;
  }
  for (unsigned i = 1; i < COUNT; i++)
    if ((i == LAUNCHER || i == RUNTIME || i == TOUCH || i == DISPLAY) &&
        !found[i])
      return false;
  // This Open Runtime asks the Sentinel for every decision (system/sentinel).
  // A catalog with an Open Runtime and no Sentinel (one from before it) is
  // refused whole, so the boot falls back to the next catalog (in the end
  // the factory's) instead of starting with no open apps.
  if (found[OPEN_RT] && !found[SENTINEL])
    return false;
  // Nor without the process manager, which holds its apps' memory (system/procmgr).
  if (found[OPEN_RT] && !found[PROCMGR])
    return false;
  // On AArch64 nor without the network bridge, which holds its sockets (services/net).
  if (VM_AARCH64 && found[OPEN_RT] && !found[NET])
    return false;
  // Nor without the Bluetooth service, which holds its HCI and the host (services/bluetooth).
  // A VIOLET_NO_BLUETOOTH=1 image has none by design (targets/moto-g-pure/build64.py):
  // nobody maps the HCI pages, and its Open Runtime answers for the service
  // itself (runtime/open/btremote.rs, cfg no_bluetooth).
#ifndef VIOLET_NO_BLUETOOTH
  if (VM_AARCH64 && found[OPEN_RT] && !found[BT])
    return false;
#endif
  // Nor without the file bridge, which holds its /data (services/files).
  if (VM_AARCH64 && found[OPEN_RT] && !found[FILES])
    return false;
  catalog_floors = floor_bytes ? floors : 0;
  catalog_floor_bytes = floor_bytes;
  for (unsigned i = 1; i < COUNT; i++)
    procs[i].package = found[i];
#ifdef VIOLET_MOTO
  // Older installed catalogs inherit Diagnostics from the factory catalog.
  if (found[USB_DIAG]) procs[USB_DIAG].package = found[USB_DIAG];
#endif
  procs[AUDIO].package = found[AUDIO];
  procs[OPEN_RT].package = found[OPEN_RT];
  procs[CAMERA].package = found[CAMERA];
  procs[SENTINEL].package = found[SENTINEL];
  procs[PROCMGR].package = found[PROCMGR];
  procs[NET].package = found[NET];
  procs[BT].package = found[BT];
  procs[FILES].package = found[FILES];
  procs[FINGERPRINT].package = found[FINGERPRINT];
  procs[GPU].package = found[GPU];
  return true;
}
static void grant(struct task *t, unsigned slot, seL4_CPtr ep, unsigned badge,
                  bool server) {
  check(seL4_CNode_Mint(t->caps, slot, t->cap_bits ? t->cap_bits : CAP_BITS, seL4_CapInitThreadCNode, ep,
                        SEL4_DEPTH, seL4_CapRights_new(!server, 0, server, !server),
                        badge));
}
static void fill_frame(seL4_CPtr frame, const unsigned char *data, unsigned n) {
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode, scratch_slot, SEL4_DEPTH,
                        seL4_CapInitThreadCNode, frame, SEL4_DEPTH, seL4_AllRights));
  check(seL4_ARM_Page_Map(scratch_slot, bootstrap.pd, SCRATCH, seL4_AllRights,
                          seL4_ARM_Default_VMAttributes));
  if (n)
    memcpy((void *)SCRATCH, data, n);
  memset((void *)(uintptr_t)(SCRATCH + n), 0, PAGE - n);
  check(seL4_ARM_Page_Unify_Instruction(scratch_slot, 0, PAGE));
  check(seL4_ARM_Page_Unmap(scratch_slot));
  check(seL4_CNode_Delete(seL4_CapInitThreadCNode, scratch_slot, SEL4_DEPTH));
}
static void private_page(struct process *p, unsigned va,
                         const unsigned char *data, unsigned n, bool exec) {
  struct task *t = &p->task;
  seL4_CPtr frame = create(ram, seL4_ARM_SmallPageObject);
  if (n)
    fill_frame(frame, data, n);
  ensure_table(t, va);
  check(seL4_ARM_Page_Map(frame, t->pd, va, seL4_CapRights_new(0, 0, 1, !exec),
                          seL4_ARM_Default_VMAttributes |
                              (exec ? 0 : seL4_ARM_ExecuteNever)));
  if (va == IPC_BUFFER)
    t->ipc = frame;
  else if (va >= BASE && va < STACK_TOP && (va - BASE) / PAGE < 64)
    p->frames[(va - BASE) / PAGE] = frame;
}
// Storage uses nested 512-byte sector buffers. Keep its stack separate from
// the package image, with an unmapped guard page below it. 48 KiB: the
// first mount of /data (format, the metadata tag's pass and the integrity
// record, violetfs/seal.rs) went past 32 KiB on AArch64. 128 KiB since the
// eMMC's multi-block runs: their batches put Storage about 2 KiB past 48 KiB
// on the phone (a VM fault at 0x023f37b0, November 29, 2026). Radio's stack is
// separate too, and so is every other own_stack service's (at
// SERVICE_STACK_TOP, clear of the private RAM at 0x02800000), so their
// packages may use the whole SERVICE_WINDOW.
enum { STORAGE_STACK_TOP = 0x02400000, STORAGE_STACK_PAGES = 32 };
// Storage's cipher scratch (services/storage/crypt/mod.rs SCRATCH, its
// DATA_BATCH): zeroed private RAM outside its package, which as .bss would
// count against the handset catalog's window.
enum { STORAGE_SCRATCH = 0x02800000, STORAGE_SCRATCH_PAGES = 4 };
enum { RADIO_STACK_TOP = 0x02600000, RADIO_STACK_PAGES = 8 };
enum { SERVICE_STACK_TOP = 0x02a00000 };
static unsigned stack_top(unsigned id) {
  return id == STORAGE ? STORAGE_STACK_TOP : id == RADIO ? RADIO_STACK_TOP
         : id == OPEN_RT || id == PROCMGR ? OPEN_STACK_TOP : own_stack(id) ? SERVICE_STACK_TOP : STACK_TOP;
}
static seL4_CPtr spare_ram(unsigned type, unsigned bits);
#if defined(VIOLET_MOTO) && VM_AARCH64
static seL4_CPtr spare_heap_pages(void);
#endif
static void prepare_process(unsigned id) {
  struct process *p = &procs[id];
  const struct package *pkg = p->package;
  if (!pkg)
    return;
  struct task *t = &p->task;
  t->pd = create(ram, VM_VSPACE_OBJECT);
  check(seL4_ARM_ASIDPool_Assign(seL4_CapInitThreadASIDPool, t->pd));
  t->cap_bits = id == OPEN_RT ? OPEN_BITS : id == PROCMGR ? PROCMGR_BITS : CAP_BITS;
  t->caps = 0;
#if defined(VIOLET_MOTO) && VM_AARCH64
  // The 64-bit handset's process manager: its 32 MiB CSpace from the shared
  // 128 MiB untyped at 0x80000000, so the 64 MiB spare one stays whole for
  // the apps' kernel memory (the kernel's own boot objects take the top of
  // 0x8c000000-0x8e000000, leaving no spare 32 MiB one).
  if (id == PROCMGR && !seL4_Untyped_Retype(ram, seL4_CapTableObject, t->cap_bits, seL4_CapInitThreadCNode, 0, 0, next_slot, 1))
    t->caps = next_slot++;
#endif
  if (!t->caps && (id == OPEN_RT || id == PROCMGR)) t->caps = spare_ram(seL4_CapTableObject, t->cap_bits);
  if (!t->caps) {
    // Without room for its table the Open Runtime starts with a minimal one and reports it.
    t->cap_bits = CAP_BITS;
    t->caps = allocate(ram, seL4_CapTableObject, CAP_BITS);
  }
  t->thread = create(ram, seL4_TCBObject);
  for (unsigned off = 0; off < pkg->size; off += PAGE) {
    unsigned n = pkg->size - off;
    private_page(p, BASE + off, pkg->bytes + off, n > PAGE ? PAGE : n,
                 off < pkg->code);
  }
#ifdef VIOLET_MOTO
  if (id == TOUCH && pkg->abi == TOUCH_ASSET_ABI) {
    unsigned bytes = (uintptr_t)touch_assets_end - (uintptr_t)touch_assets;
    for (unsigned off = 0; off < bytes; off += PAGE) {
      seL4_CPtr frame = create(ram, seL4_ARM_SmallPageObject);
      unsigned n = bytes - off;
      fill_frame(frame, touch_assets + off, n < PAGE ? n : PAGE);
      ensure_table(t, TOUCH_ASSET_VA + off);
      check(seL4_ARM_Page_Map(frame, t->pd, TOUCH_ASSET_VA + off, seL4_CapRights_new(0,0,1,0),
                              seL4_ARM_Default_VMAttributes | seL4_ARM_ExecuteNever));
    }
  }
#endif
  if (id == RUNTIME) {
    check(pkg->size > 0x38000);
    for (unsigned i = 3; i <= 8; i++)
      private_page(p, STACK_TOP - i * PAGE, 0, 0, false);
  }
  // Audio keeps the microphone recording in 128 KiB of zeroed private RAM.
  if (id == AUDIO)
    for (unsigned off = 0; off < 0x20000; off += PAGE) private_page(p, 0x02800000 + off, 0, 0, false);
  // Display's consent snapshot is private, zeroed, and never mapped into
  // Open Runtime. Size is SNAPSHOT_BYTES in runtime/protocol.rs, rounded up.
  if (id == DISPLAY)
    for (unsigned off = 0; off < (720u / 2u) * (1600u / 2u) * 3u; off += PAGE)
      private_page(p, 0x02800000 + off, 0, 0, false);
  // The Sentinel's heap: zeroed, private.
  if (id == SENTINEL)
    for (unsigned off = 0; off < SENTINEL_HEAP_BYTES; off += PAGE) private_page(p, SENTINEL_HEAP + off, 0, 0, false);
  // The network bridge's heap (the resolver's table, a datagram at a time).
  // And the Bluetooth service's (the host, the multiplexer, their queues),
  // with its stack in the same section's last 64 KiB.
  if (id == NET || id == BT) {
    unsigned heap = id == BT ? BT_HEAP_BYTES : NET_HEAP_BYTES;
    _Static_assert(NET_HEAP == BT_HEAP && BT_HEAP_BYTES + BT_STACK_PAGES * PAGE == NET_HEAP_BYTES, "one section each");
#if defined(VIOLET_MOTO) && VM_AARCH64
    // The handset's shared untyped is 8 MiB for every component's private
    // pages: each 1 MiB comes from a spare untyped (spare_heap_pages).
    seL4_CPtr first = spare_heap_pages();
    if (first)
      for (unsigned off = 0; off < NET_HEAP_BYTES; off += PAGE) {
        seL4_Word va = off < heap ? NET_HEAP + off : stack_top(id) - (NET_HEAP_BYTES - off);
        ensure_table(t, va);
        check(seL4_ARM_Page_Map(first + off / PAGE, t->pd, va, seL4_CapRights_new(0, 0, 1, 1),
                                seL4_ARM_Default_VMAttributes | seL4_ARM_ExecuteNever));
      }
    else
#endif
      for (unsigned off = 0; off < NET_HEAP_BYTES; off += PAGE)
        private_page(p, off < heap ? NET_HEAP + off : stack_top(id) - (NET_HEAP_BYTES - off), 0, 0, false);
  }
#ifdef VIOLET_MOTO
  if (pkg->id==RADIO && (pkg->abi==(3|ABI_ARCH) || pkg->abi==(4|ABI_ARCH)))
    for (unsigned off=0;off<(pkg->abi==(4|ABI_ARCH) ? 0x30000u : 0x20000u);off+=PAGE) private_page(p,0x02800000+off,0,0,false);
#endif
#ifdef FOGONA_WLAN_LOADER
  if (pkg->id == RADIO && pkg->abi == (5 | ABI_ARCH))
    for (unsigned off = 0; off < 0x100000; off += PAGE) private_page(p, 0x02800000 + off, 0, 0, false);
#endif
  if (id == STORAGE) {
    for (unsigned i = 1; i <= STORAGE_STACK_PAGES; i++)
      private_page(p, STORAGE_STACK_TOP - i * PAGE, 0, 0, false);
    for (unsigned i = 0; i < STORAGE_SCRATCH_PAGES; i++)
      private_page(p, STORAGE_SCRATCH + i * PAGE, 0, 0, false);
  } else if (id == RADIO) {
    for (unsigned i = 1; i <= RADIO_STACK_PAGES; i++)
      private_page(p, RADIO_STACK_TOP - i * PAGE, 0, 0, false);
  } else if (id == OPEN_RT || id == PROCMGR) {
    for (unsigned i = 1; i <= OPEN_STACK_PAGES; i++)
      private_page(p, OPEN_STACK_TOP - i * PAGE, 0, 0, false);
  } else if (id == BT) {
    // Its stack is the heap section's last 64 KiB (above).
  } else if (id == FINGERPRINT || id == DISPLAY) {
    // Display's AArch64 overlay painting can exceed two pages. Keep a
    // guard page below the enlarged stack, like the other private stacks.
    for (unsigned i = 1; i <= 4; i++)
      private_page(p, stack_top(id) - i * PAGE, 0, 0, false);
  } else {
    private_page(p, stack_top(id) - 2 * PAGE, 0, 0, false);
    private_page(p, stack_top(id) - PAGE, 0, 0, false);
  }
  private_page(p, IPC_BUFFER, 0, 0, false);
  grant(t, FAULT_SLOT, life, 16 + id, false);
  // Storage and Radio on cores of their own when there are enough, and USB
  // Diagnostics and Camera beside Storage (service_core.h).
  // The rest go with the Open Runtime (core 0, or the Moto G Play's A73 1),
  // but Power and Audio, which stay with this supervisor on core 0.
  unsigned core = service_core(id == STORAGE || id == USB_DIAG || id == CAMERA ? SERVICE_CORE_STORAGE
                               : id == RADIO ? SERVICE_CORE_RADIO
                               : id == DISPLAY ? SERVICE_CORE_DISPLAY
                               : id == TOUCH ? SERVICE_CORE_TOUCH
                               : id == POWER || id == AUDIO ? 0 : SERVICE_CORE_RUNTIME,
                               (unsigned)boot->numNodes);
  (void)core;
  seL4_Word guard = seL4_CNode_CapData_new(0, SEL4_DEPTH - t->cap_bits).words[0];
#ifdef CONFIG_KERNEL_MCS
  check(seL4_TCB_Configure(t->thread, t->caps, guard, t->pd, 0, IPC_BUFFER, t->ipc));
  // The fault endpoint is named in this CSpace; a Reply object for receiving.
  seL4_CPtr fault = next_slot++;
  check(seL4_CNode_Mint(seL4_CapInitThreadCNode, fault, SEL4_DEPTH, seL4_CapInitThreadCNode, life, SEL4_DEPTH,
                        seL4_CapRights_new(1, 0, 0, 1), 16 + id));
  give_time_on(t->thread, 100, fault, core);
  seL4_CPtr reply = create(ram, seL4_ReplyObject);
  check(seL4_CNode_Move(t->caps, REPLY_SLOT, t->cap_bits, seL4_CapInitThreadCNode, reply, SEL4_DEPTH));
#else
  check(seL4_TCB_Configure(t->thread, FAULT_SLOT, t->caps, guard, t->pd, 0,
                           IPC_BUFFER, t->ipc));
  check(seL4_TCB_SetPriority(t->thread, seL4_CapInitThreadTCB, 100));
#ifdef CONFIG_ENABLE_SMP_SUPPORT
  // A core the kernel refuses leaves the thread on core 0.
  if (core) (void)seL4_TCB_SetAffinity(t->thread, core);
#endif
#endif
}
// The timekeeper (timekeeper_thread.h): one thread that owns the user timer,
// so a process's delay blocks instead of spinning and the CPU can idle.
#include "timekeeper_thread.h"
static void start(unsigned id) {
  struct process *p = &procs[id];
  if (p->running)
    return;
  // r1 (x1): TK_LIVE if the process may sleep on the timekeeper (runtime/transport.c).
  seL4_UserContext regs = {.pc = BASE, .sp = stack_top(id), .VM_ARG0 = id, .VM_ARG1 = timekeeper_token(id)};
#if defined(VIOLET_MOTO) && VM_AARCH64
  // x2: WATCH_MAGIC if the watch page is mapped in this process (watch_map).
  if (watch_mask >> id & 1) regs.VM_ARG2 = WATCH_MAGIC;
#endif
  check(seL4_TCB_WriteRegisters(p->task.thread, 1, 0,
                                sizeof(regs) / sizeof(seL4_Word), &regs));
  p->running = true;
}
static void quit_app(unsigned id) {
  struct process *p = &procs[id];
  if (!p->running)
    return;
  check(seL4_TCB_Suspend(p->task.thread));
  for (unsigned off = p->package->code; off < p->package->size; off += PAGE) {
    unsigned n = p->package->size - off;
    fill_frame(p->frames[off / PAGE], p->package->bytes + off,
               n > PAGE ? PAGE : n);
  }
  for (unsigned i = 62; i < 64; i++)
    fill_frame(p->frames[i], 0, 0);
  fill_frame(p->task.ipc, 0, 0);
  p->running = false;
}
static void surface(unsigned id) {
  struct task *display = &procs[DISPLAY].task;
  ensure_table(display, 0x06000000 + (id - 1) * 0x100000);
  struct task *app = &procs[id].task;
  if (app->pd)
    ensure_table(app, 0x06000000);
  // 64 KiB frames (4 KiB pages on AArch64, vm.h).
  for (unsigned off = 0; off < 240 * 400 * 4; off += VM_64K_STEP) {
    seL4_CPtr f = create(ram, VM_64K_OBJECT);
    check(seL4_ARM_Page_Map(
        f, display->pd, 0x06000000 + (id - 1) * 0x100000 + off,
        seL4_CapRights_new(0, 0, 1, 0),
        seL4_ARM_Default_VMAttributes | seL4_ARM_ExecuteNever));
    if (app->pd) {
      seL4_CPtr copy = next_slot++;
      check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH,
                            seL4_CapInitThreadCNode, f, SEL4_DEPTH, seL4_AllRights));
      check(seL4_ARM_Page_Map(copy, app->pd, 0x06000000 + off, seL4_AllRights,
                              seL4_ARM_Default_VMAttributes |
                                  seL4_ARM_ExecuteNever));
    }
  }
}
// The last frame the last map_device call made. On AArch32 that is the last
// capability made; on AArch64 a mapping may make page tables after its frames.
#define LAST_FRAME (VM_AARCH64 ? WINDOW_FIRST + WINDOW_COUNT - 1 : next_slot - 1)
static void *device(unsigned id, unsigned pa, unsigned va, unsigned bits) {
  mapping = id ? &procs[id].task : &bootstrap;
  return map_device(pa, va, bits);
}
#if VM_AARCH64
// The same with chosen rights (targets/board/board.py reads them here).
static void *device_rights(unsigned id, unsigned pa, unsigned va, unsigned bits, seL4_CapRights_t rights) {
  mapping = id ? &procs[id].task : &bootstrap;
  return map_device_rights(pa, va, bits, rights);
}
#endif
#ifdef VIOLET_MOTO
// Share an already allocated device frame with the supervisor without
// allocating the same physical address from its untyped a second time.
// The device frame the last mapping made (LAST_FRAME), also mapped writable
// and uncached into the supervisor at root_va, whatever rights the process got.
// `pa` is that frame's physical address, for the board's inventory of the
// supervisor's windows (targets/board/board.py reads it here).
static void root_device(unsigned pa, unsigned root_va) {
  (void)pa;
  unsigned frame = LAST_FRAME;
  ensure_table(&bootstrap, root_va);
  unsigned copy = next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH,
                        seL4_CapInitThreadCNode, frame, SEL4_DEPTH, seL4_AllRights));
  check(seL4_ARM_Page_Map(copy, bootstrap.pd, root_va, seL4_AllRights, seL4_ARM_ExecuteNever));
}
static void board_device(unsigned id, unsigned pa, unsigned va, unsigned root_va) {
  device(id, pa, va, 12);
  root_device(pa, root_va);
}
// The display engine's way to memory before Display starts: words 368-427
// of Display's status page (moto-package display-status) get what the
// bootloader left in the M4U (0x000-0x07f), the interrupt polarity
// (sysirq, MCUCFG 0xa80-0xacf) and SMI larb0's ports (0x380-0x39f).
static void display_engine(volatile unsigned *status) {
  volatile unsigned *m4u = (void *)0x09709000, *mcucfg = (void *)0x0970c000, *larb = (void *)0x0970b000;
  for (unsigned i = 0; i < 32; i++) status[368 + i] = m4u[i];
  for (unsigned i = 0; i < 20; i++) status[400 + i] = mcucfg[0xa80 / 4 + i];
  for (unsigned i = 0; i < 8; i++) status[420 + i] = larb[0x380 / 4 + i];
}
// The supervisor's record of the M4U (m4u_state), copied to a page that
// Display and USB Diagnostics map read-only (0x09812000 in Display, 0x0920a000
// in USB Diagnostics, M4U_PAGE_VA here; `moto-package display-status`):
// words 0-2 PT_BASE (0: no table), the protect page and the display ports
// translated (a mask: 0xf, confined); 3-6 the faults the M4U recorded since
// boot (a display read outside its table), the last one's FAULT_ST1,
// FAULT_VA and INT_ID. Kept here, not on a page Display can write: Display
// is the party the M4U confines.
enum { M4U_PAGE_VA = 0x09711000, OVL_ROOT_VA = 0x09712000, M4U_CONFINED = 0xf };
#if VM_AARCH64 && defined(VIOLET_DISPLAY_OVERLAY)
static unsigned m4u_state[7];
static void m4u_publish(void) {
  volatile unsigned *page = (volatile unsigned *)M4U_PAGE_VA;
  for (unsigned i = 0; i < 7; i++) page[i] = m4u_state[i];
  __asm__ volatile("dsb sy" ::: "memory");
}
// The M4U confines the display engine's reads (system/supervisor/m4u.rs): a
// table, in 64 KiB of the supervisor's own memory, that maps only the
// bootloader's framebuffer (scanout and its second buffer) and the Open
// Runtime's two surfaces, each page to itself; a zeroed page that a read
// of any other address gets instead; then larb0's display ports switched to
// it. Before DISP_OVL0 is mapped into Display: wire() maps it writable only
// when this returns M4U_CONFINED, and read-only otherwise (Display then
// copies, services/display/process.rs). Built again on every wire(): the
// memory is the build's, freed by dismantle(), which first puts the display
// ports back on physical addresses (display_engine_release).
static void map_shared(seL4_CPtr frame, struct task *t, unsigned va, seL4_CapRights_t rights);
extern unsigned m4u_build(unsigned *table, unsigned pa, const unsigned *ranges, unsigned n);
extern unsigned m4u_enable(volatile unsigned *m4u, volatile unsigned *larb, unsigned pt_base, unsigned protect);
extern unsigned m4u_disable(volatile unsigned *m4u, volatile unsigned *larb);
enum { M4U_TABLE_VA = 0x09720000, M4U_PROTECT_VA = 0x09730000 };
static void clean_to_memory(unsigned long a, unsigned long end) {
  for (a &= ~63ul; a < end; a += 64) __asm__ volatile("dc civac, %0" ::"r"(a) : "memory");
  __asm__ volatile("dsb sy" ::: "memory");
}
static unsigned display_iommu(void) {
  static const unsigned ranges[] = {0x79450000, 0x00fb0000, 0xc6000000, 720 * 1600 * 4 + 4096,
                                    0xc6800000, 720 * 1600 * 4 + 4096};
  m4u_state[0] = m4u_state[1] = m4u_state[2] = 0;
  seL4_CPtr memory = allocate(ram, seL4_UntypedObject, 16), first = next_slot;
  if (boot->empty.end - next_slot < 16) stop();
  check(seL4_Untyped_Retype(memory, seL4_ARM_SmallPageObject, 0, seL4_CapInitThreadCNode, 0, 0, next_slot, 16));
  next_slot += 16;
  for (unsigned i = 0; i < 16; i++) map_shared(first + i, &bootstrap, M4U_TABLE_VA + i * PAGE, seL4_AllRights);
  seL4_CPtr protect = create(ram, seL4_ARM_SmallPageObject);
  map_shared(protect, &bootstrap, M4U_PROTECT_VA, seL4_AllRights);
  seL4_ARM_Page_GetAddress_t table = seL4_ARM_Page_GetAddress(first), zero = seL4_ARM_Page_GetAddress(protect);
  if (table.error || zero.error) return 0;
  unsigned pt = m4u_build((unsigned *)M4U_TABLE_VA, (unsigned)table.paddr, ranges, 3);
  // The M4U walks memory, not the cache.
  clean_to_memory(M4U_TABLE_VA, M4U_TABLE_VA + 16 * PAGE);
  clean_to_memory(M4U_PROTECT_VA, M4U_PROTECT_VA + PAGE);
  if (!pt) return 0;
  m4u_state[0] = pt;
  m4u_state[1] = (unsigned)zero.paddr;
  m4u_state[2] = m4u_enable((volatile unsigned *)0x09709000, (volatile unsigned *)0x0970b000, pt, (unsigned)zero.paddr);
  // Some display ports did not switch: none translate, as the bootloader left them.
  if (m4u_state[2] != M4U_CONFINED) m4u_state[2] = m4u_disable((volatile unsigned *)0x09709000, (volatile unsigned *)0x0970b000);
  return m4u_state[2];
}
// On every health check: a fault the M4U recorded (a display read outside
// its table) is counted (m4u_state 3-6), then cleared so the next one is
// seen. Display's probe at start makes the first.
static void display_iommu_watch(void) {
  volatile unsigned *m4u = (volatile unsigned *)0x09709000;
  if (m4u_state[2] != M4U_CONFINED) return;
  unsigned faults = m4u[0x134 / 4];
  if (!faults) return;
  m4u_state[4] = faults;
  m4u_state[5] = m4u[0x13c / 4];
  m4u_state[6] = m4u[0x150 / 4];
  m4u_state[3]++;
  unsigned control = m4u[0x120 / 4];
  m4u[0x120 / 4] = control | 1u << 12; // INT_CONTROL0: clear
  m4u[0x120 / 4] = control;
  __asm__ volatile("dsb sy" ::: "memory");
  m4u_publish();
}
// DISP_OVL0's end-of-frame interrupt for Display (services/display/process.rs):
// GIC 249, level-low in the device tree, so the interrupt polarity
// controller (sysirq, MCUCFG 0xa80) inverts it for the GIC, as Linux's
// mtk-sysirq does; bound to Display's notification with its own badge. The
// handler is kept (ovl_irq_handler) and deleted by dismantle(), as Touch's is.
enum { OVL0_SPI = 217 };
static seL4_CPtr ovl_irq_handler;
static void display_frame_irq(void) {
  if (!display_note) return;
  volatile unsigned *intpol = (volatile unsigned *)(0x0970c000 + 0xa80) + OVL0_SPI / 32;
  *intpol |= 1u << (OVL0_SPI % 32);
  __asm__ volatile("dsb sy" ::: "memory");
  seL4_CPtr badged = next_slot++, irq = next_slot++;
  check(seL4_CNode_Mint(seL4_CapInitThreadCNode, badged, SEL4_DEPTH, seL4_CapInitThreadCNode, display_note, SEL4_DEPTH,
                        seL4_AllRights, DISPLAY_FRAME_BADGE));
  if (seL4_IRQControl_GetTrigger(seL4_CapIRQControl, OVL0_SPI + 32, 0, seL4_CapInitThreadCNode, irq, SEL4_DEPTH))
    return;
  ovl_irq_handler = irq;
  if (!seL4_IRQHandler_SetNotification(irq, badged))
    check(seL4_CNode_Copy(procs[DISPLAY].task.caps, DISPLAY_SLOT_FRAME_IRQ, CAP_BITS, seL4_CapInitThreadCNode, irq,
                          SEL4_DEPTH, seL4_AllRights));
}
// Before the system is rebuilt (dismantle, every process suspended): every
// layer of DISP_OVL0 that reads outside the bootloader's framebuffer (the Open
// Runtime's surface, the confinement probe: Display's) off, its interrupt
// off, and larb0's display ports back on physical addresses with PT_BASE 0,
// as the bootloader left them. So no layer an old Display set shows over the
// new lock screen, and the M4U walks nothing in the memory about to be freed
// (its table among it) until wire() sets it up again; meanwhile the engine
// reads only the framebuffer, and only the supervisor can write DISP_OVL0.
static bool ovl_root_mapped;
static void display_engine_release(void) {
  if (!ovl_root_mapped) return;
  ovl_root_mapped = false;
  volatile unsigned *ovl = (volatile unsigned *)OVL_ROOT_VA;
  ovl[0x004 / 4] = 0; // INTEN
  unsigned src_con = ovl[0x02c / 4], off = 0;
  for (unsigned n = 1; n < 4; n++)
    if (src_con & 1u << n && ovl[(0xf40 + 0x20 * n) / 4] - 0x79450000u >= 0x00fb0000u) off |= 1u << n;
  ovl[0x02c / 4] = src_con & ~off; // SRC_CON first, then those layers' readers
  for (unsigned n = 1; n < 4; n++)
    if (off & 1u << n) ovl[(0x0c0 + 0x20 * n) / 4] = 0;
  __asm__ volatile("dsb sy" ::: "memory");
  if (m4u_state[0]) m4u_disable((volatile unsigned *)0x09709000, (volatile unsigned *)0x0970b000);
  m4u_state[0] = m4u_state[1] = m4u_state[2] = 0;
}
#endif
#endif
static void reset_allocator(void) {
  memset(&bootstrap, 0, sizeof(bootstrap));
  memset(procs, 0, sizeof(procs));
  next_slot = boot->empty.start;
  bootstrap.pd = seL4_CapInitThreadVSpace;
  unsigned largest = 0;
  for (unsigned i = 0; i < boot->untyped.end - boot->untyped.start; i++) {
    seL4_UntypedDesc d = boot->untypedList[i];
    cursor[i] = d.paddr;
    if (!d.isDevice && d.sizeBits > largest) {
      largest = d.sizeBits;
      ram = boot->untyped.start + i;
    }
  }
  ensure_table(&bootstrap, SCRATCH);
  scratch_slot = next_slot++;
}
#ifdef VIOLET_MOTO
extern unsigned record_boot_stage(unsigned char stage);
static seL4_CPtr boot_display_frame;
static volatile unsigned boot_stages;
static void boot_stage(unsigned stage) {
  // Record completed stage without stamping debug squares over the Violet OS splash.
  boot_stages |= 1u << stage;
  __sync_synchronize();
}
#endif
#if defined(VIOLET_MOTO) && VM_AARCH64
#include "../../platform/sel4/board/moto_pool.h"
// The 64-bit handset's pool pieces (moto_pool.h), made each build: device
// untypeds come from the kernel's in ascending address order, so the ones
// below the framebuffer and in 0xa0000000-0xc0000000 are made first
// (build_group), 0xc8000000 and 0xd0000000 after the surfaces (open_runtime)
// and those above Camera's frames last (after camera_frames). Only a piece
// the loader found free of reservations (its "POOL" mask) is given to the
// process manager; the others' slots stay empty. The mask is in the handoff
// page, which the supervisor maps only after build_group (HANDOFF_VA), so
// build_group's pieces are made unconditionally and checked when given.
static seL4_CPtr moto_pool_cap[MOTO_POOL_PIECES];
static unsigned moto_pool_free(void) {
  volatile unsigned *handoff = (volatile unsigned *)0x09f00000;
  return handoff[0xfffb0 / 4] == 0x4c4f4f50u ? handoff[0xfffb4 / 4] : 0;
}
static void moto_pool_make(seL4_Word lo, seL4_Word hi, unsigned free) {
  for (unsigned i = 0; i < MOTO_POOL_PIECES; i++)
    if (moto_pool[i].pa >= lo && moto_pool[i].pa < hi && (free >> i & 1))
      moto_pool_cap[i] = device_untyped(moto_pool[i].pa, moto_pool[i].bits);
}
#endif
static void build_group(void) {
  reset_allocator();
#if defined(VIOLET_MOTO) && VM_AARCH64
  memset(moto_pool_cap, 0, sizeof moto_pool_cap);
  moto_pool_make(0x44000000, 0x79450000, ~0u);
  moto_pool_make(0xa0000000, 0xc0000000, ~0u);
#endif
#ifdef VIOLET_MOTO
  device(0, 0x79450000, 0x07900000, 16);
  // On AArch64 the 64 KiB are WINDOW_COUNT pages from WINDOW_FIRST.
  boot_display_frame = VM_AARCH64 ? WINDOW_FIRST : next_slot - 1;
  boot_stage(0);
#endif
  const struct archive *factory = (const void *)builtin_catalog;
  check(!parse(factory, builtin_catalog_end - builtin_catalog));
}
#ifdef VIOLET_QEMU
struct device_page {
  unsigned id, pa, va;
  seL4_CPtr frame;
  // 16 for a 64 KiB frame; 0 is a 4 KiB page.
  unsigned bits;
#if VM_AARCH64
  // What map_device made of it: `pieces` frames of 2^piece_bits from `frame`
  // (sixteen pages for a 64 KiB row: AArch64 has no 64 KiB frame).
  unsigned pieces, piece_bits;
#endif
};
static struct device_page devices[] = {
    {TOUCH, 0x09000000, 0x09003000, 0},   {RADIO, 0x09010000, 0x09004000, 0},
#if VM_AARCH64 && !defined(VIOLET_FOGONA)
    // The Mac emulator's frame doorbell (docs/design/doorbell-frame-signaling.md):
    // QEMU virt's second PL011, for Display alone. QEMU has it only when the
    // host gives it a second -serial, and says so in the parameter page below;
    // Display never touches it otherwise (services/display/process.rs BELL_UART).
    {DISPLAY, 0x09040000, 0x09840000, 0},
#endif
    {STORAGE, 0x0a000000, 0x0a000000, 0}, {RADIO, 0x0a001000, 0x09001000, 0},
    {RADIO, 0x0a002000, 0x09003000, 0},   {0, 0x0a003000, 0x0a003000, 0},
    {TOUCH, 0x49000000, 0x09005000, 0},   {RADIO, 0x49001000, 0x09000000, 0},
    {POWER, 0x49002000, 0x09000000, 0},
    // The device root key blob (tools/root_key.py), for Storage alone.
    {STORAGE, 0x49003000, 0x0b004000, 0},
#if VM_AARCH64 && !defined(VIOLET_FOGONA)
    // The frame doorbell's parameter page (Display, read-only): word 0 is
    // "BEL1" when the host armed the doorbell this boot, 0 otherwise. Nothing
    // else is in the page and nothing else reads it.
    {DISPLAY, 0x49005000, 0x09841000, 0},
#endif
#if VM_AARCH64 && !defined(VIOLET_FOGONA)
    // Not on Fogona, whose socket pages are at 0x09400000-0x0964d000.
    // Installs from the Mac (tools/emulator_push.py, run.py
    // VIOLET_EMULATOR_BUNDLE): the handset's USB install window, a control
    // page and 64 KiB of data, at the same place in the Open Runtime
    // (runtime/open/mod.rs `usb_installs`).
    {OPEN_RT, 0x49100000, 0x09500000, 0}, {OPEN_RT, 0x49101000, 0x09501000, 0},
    {OPEN_RT, 0x49102000, 0x09502000, 0}, {OPEN_RT, 0x49103000, 0x09503000, 0},
    {OPEN_RT, 0x49104000, 0x09504000, 0}, {OPEN_RT, 0x49105000, 0x09505000, 0},
    {OPEN_RT, 0x49106000, 0x09506000, 0}, {OPEN_RT, 0x49107000, 0x09507000, 0},
    {OPEN_RT, 0x49108000, 0x09508000, 0}, {OPEN_RT, 0x49109000, 0x09509000, 0},
    {OPEN_RT, 0x4910a000, 0x0950a000, 0}, {OPEN_RT, 0x4910b000, 0x0950b000, 0},
    {OPEN_RT, 0x4910c000, 0x0950c000, 0}, {OPEN_RT, 0x4910d000, 0x0950d000, 0},
    {OPEN_RT, 0x4910e000, 0x0950e000, 0}, {OPEN_RT, 0x4910f000, 0x0950f000, 0},
    {OPEN_RT, 0x49110000, 0x09510000, 0},
    // Unified QEMU shared-memory ring (VSHM, 448 KiB at 0x49120000..0x4918ffff,
    // 16 KiB-aligned): Display-only touch frames/acks first, then Open Runtime
    // control/event/log/cmd/bulk pages.
    {DISPLAY, 0x49120000, 0x09808000, 0}, {DISPLAY, 0x49121000, 0x09809000, 0},
    {DISPLAY, 0x49122000, 0x0980a000, 0},
    {OPEN_RT, 0x49124000, 0x09524000, 0},
    {OPEN_RT, 0x49128000, 0x09528000, 0},
    {OPEN_RT, 0x49129000, 0x09529000, 0}, {OPEN_RT, 0x4912a000, 0x0952a000, 0},
    {OPEN_RT, 0x4912b000, 0x0952b000, 0}, {OPEN_RT, 0x4912c000, 0x0952c000, 0},
    {OPEN_RT, 0x49130000, 0x09530000, 0, 16},
    {OPEN_RT, 0x49140000, 0x09540000, 0, 16},
    {OPEN_RT, 0x49150000, 0x09550000, 0, 16},
    {OPEN_RT, 0x49160000, 0x09560000, 0, 16},
    {OPEN_RT, 0x49170000, 0x09570000, 0, 16},
    {OPEN_RT, 0x49180000, 0x09580000, 0, 16},
    // VSHM Audio ("VAUD"): 16 KiB-isolated H2G control (RO to Audio),
    // G2H guest header (RW), and 128 KiB 48 kHz stereo S16LE ring.
    // Legacy 0x49204000 ("AUD1") stays untouched for viewer.c and qemu32 tests.
    {AUDIO, 0x491a0000, 0x09100000, 0},
    {AUDIO, 0x491a4000, 0x09104000, 0},
    {AUDIO, 0x491b0000, 0x09110000, 0, 16},
    {AUDIO, 0x491c0000, 0x09120000, 0, 16},
#endif
    {STORAGE, 0x49200000, 0x0b000000, 0},
    {RADIO, 0x49201000, 0x09002000, 0},   {RADIO, 0x49202000, 0x09005000, 0},
    {0, 0x49203000, 0x0b003000, 0},
    // Emulated sound card: control page, an eight-page PCM ring,
    {AUDIO, 0x49204000, 0x09000000, 0}, {AUDIO, 0x49205000, 0x09001000, 0},
    {AUDIO, 0x49206000, 0x09002000, 0}, {AUDIO, 0x49207000, 0x09003000, 0},
    {AUDIO, 0x49208000, 0x09004000, 0}, {AUDIO, 0x49209000, 0x09005000, 0},
    {AUDIO, 0x4920a000, 0x09006000, 0}, {AUDIO, 0x4920b000, 0x09007000, 0},
    {AUDIO, 0x4920c000, 0x09008000, 0},
    // and the two-page microphone ring.
    {AUDIO, 0x4920d000, 0x09009000, 0}, {AUDIO, 0x4920e000, 0x0900a000, 0},
    // Open Runtime log ring: what open apps write to stdout and stderr.
    {OPEN_RT, 0x49220000, 0x09000000, 0},
    // Open apps' sockets ("NET2", runtime/open/net.rs), served by the emulator's
    // host relay (tools/net_relay.py): 0xd0000 bytes from 0x49230000, at
    // 0x09400000 in the Open Runtime, in 64 KiB frames except beside the
    // Bluetooth pages. First the control page, the slot headers and nine
    // slots' rings (tools/test_net_layout.py checks these rows).
    {OPEN_RT, 0x49230000, 0x09400000, 0, 16},
    {OPEN_RT, 0x49240000, 0x09410000, 0, 16},
    {OPEN_RT, 0x49250000, 0x09420000, 0, 16},
    {OPEN_RT, 0x49260000, 0x09430000, 0, 16},
    // Bluetooth HCI (runtime/open/hci.rs): plain memory, no controller
    // serves it in QEMU; the Bluetooth service's on AArch64 (bt_task).
    {OPEN_RT, 0x49270000, 0x09440000, 0},
    {OPEN_RT, 0x49271000, 0x09441000, 0},
    // The other 23 slots' rings, from 0x49273000.
    {OPEN_RT, 0x49273000, 0x09443000, 0},
    {OPEN_RT, 0x49274000, 0x09444000, 0},
    {OPEN_RT, 0x49275000, 0x09445000, 0},
    {OPEN_RT, 0x49276000, 0x09446000, 0},
    {OPEN_RT, 0x49277000, 0x09447000, 0},
    {OPEN_RT, 0x49278000, 0x09448000, 0},
    {OPEN_RT, 0x49279000, 0x09449000, 0},
    {OPEN_RT, 0x4927a000, 0x0944a000, 0},
    {OPEN_RT, 0x4927b000, 0x0944b000, 0},
    {OPEN_RT, 0x4927c000, 0x0944c000, 0},
    {OPEN_RT, 0x4927d000, 0x0944d000, 0},
    {OPEN_RT, 0x4927e000, 0x0944e000, 0},
    {OPEN_RT, 0x4927f000, 0x0944f000, 0},
    {OPEN_RT, 0x49280000, 0x09450000, 0, 16},
    {OPEN_RT, 0x49290000, 0x09460000, 0, 16},
    {OPEN_RT, 0x492a0000, 0x09470000, 0, 16},
    {OPEN_RT, 0x492b0000, 0x09480000, 0, 16},
    {OPEN_RT, 0x492c0000, 0x09490000, 0, 16},
    {OPEN_RT, 0x492d0000, 0x094a0000, 0, 16},
    {OPEN_RT, 0x492e0000, 0x094b0000, 0, 16},
    {OPEN_RT, 0x492f0000, 0x094c0000, 0, 16}};
#else
static unsigned handset_report[6];
static unsigned uploaded, upload_size, upload_crc;
// The composed catalog Storage commits (two sections, read-only in Storage
// at 0x0d100000), and the USB trial's copy of a candidate package, which must
// outlive a group teardown: in the device section after the installed
// catalog's 1.4375 MiB, below the loader's bank word at its last word.
static seL4_CPtr catalog_candidate_frame[2];
static unsigned char *usb_scratch;
static const struct package *factory_usb;
static bool usb_factory_only;
static unsigned usb_trial_bytes, usb_trial_generation;
enum usb_failure { USB_HEALTHY, USB_FAULT, USB_TIMEOUT, USB_DEPENDENCY_FAULT };
static enum usb_failure usb_last_failure;
// Kept in the read-only image so virtual-board tests can shorten the trial.
static const volatile unsigned usb_trial_timeout_ms = 45000;
static unsigned long long usb_deadline;
static unsigned long long ticks64(void);
#endif
extern unsigned volume_load(void *destination);
extern bool volume_commit(const void *data, unsigned length, unsigned active);
extern bool volume_reject(unsigned active);
static unsigned volume_bank;
// The largest installed catalog this supervisor boots or composes: 1.4375 MiB
// on the handset, 1.9375 MiB on QEMU, whose staged and installed windows are
// 2 MiB, below (image/packages/package_format.py HANDSET_LIMIT and QEMU_LIMIT,
// catalog_volume.rs); Fogona has its own bound and mapping in
// fogona_supervisor.h. The factory catalog is in this image and may be larger
// (package_format.py FACTORY_LIMIT).
#if defined(VIOLET_MOTO)
enum { CATALOG_LIMIT = 0x170000 };
#elif defined(VIOLET_QEMU) && !defined(VIOLET_FOGONA)
enum { CATALOG_LIMIT = 0x1f0000 };
#else
enum { CATALOG_LIMIT = 1 << 20 };
#endif
static const struct package *inbox;
static struct archive *local_catalog, *new_catalog;
#ifdef VIOLET_MOTO
#ifdef VIOLET_DEVELOPER_KEY
#include "developer-key.h"
// An ASN.1 P-256 signature by `key` over the SHA-256 of `data` (verify.rs).
extern bool package_detached_verify(const unsigned char *key, const void *data, unsigned size,
                                    const unsigned char *der, unsigned len);
#endif
// USB provisioning lives only in supervisor RAM. Only Radio may retrieve it.
static unsigned char profile_name[32], profile_key[32];
static unsigned profile_length, profile_transaction, profile_epoch;
static unsigned long long profile_ticks;
static bool profile_pending, profile_ready;
static unsigned join_job;
static unsigned char package_signature[72];
static bool signature_started, package_authorized;
static bool signed_update(unsigned size) {
#ifndef VIOLET_DEVELOPER_KEY
  // A release image pins no developer key, so nothing is activated over USB:
  // packages are installed only by confirmation on the handset (Apps, Install
  // Package), and USB Diagnostics, which that path excludes, changes only
  // with the boot image.
  (void)size;
  (void)package_signature;
  return false;
#else
  if (!upload_size || uploaded != upload_size || (inbox->id != RADIO && inbox->id != USB_DIAG) ||
      !valid_package(inbox, uploaded)) return false;
  _Static_assert(sizeof(developer_key) == 65, "an uncompressed P-256 point");
  return package_detached_verify(developer_key, inbox, uploaded, package_signature, size);
#endif
}
#endif
static bool valid_inbox(void) {
#ifdef VIOLET_MOTO
  return upload_size && uploaded == upload_size && valid_package(inbox, upload_size);
#else
  return valid_package(inbox, 1 << 20);
#endif
}
static const char *title(const struct package *p) {
  static const char names[][16] = {"",      "LAUNCHER", "STOPWATCH",  "RUNTIME",
                                   "TOUCH", "DISPLAY",  "STORAGE",    "RADIO",
                                   "POWER", "",         "WI-FI SETUP"};
  static const char diag_name[16] = "USB DIAGNOSTICS", audio_name[16] = "AUDIO",
                    open_name[16] = "OPEN RUNTIME", camera_name[16] = "CAMERA";
  if (p->id == USB_DIAG) return diag_name;
  if (p->id == CAMERA) return camera_name;
  if (p->id == SENTINEL) return "SENTINEL\0\0\0\0\0\0\0";
  if (p->id == PROCMGR) return "PROCESS MANAGER";
  if (p->id == NET) return "NETWORK BRIDGE\0";
  if (p->id == BT) return "BLUETOOTH\0\0\0\0\0\0";
  if (p->id == FILES) return "FILE BRIDGE\0\0\0\0";
  if (p->id == FINGERPRINT) return "FINGERPRINT\0\0\0\0";
  if (p->id == GPU) return "GPU\0\0\0\0\0\0\0\0\0\0\0\0";
  if (p->id == AUDIO) return audio_name;
  if (p->id == OPEN_RT) return open_name;
  return p->id >= 11 ? (const char *)p->bytes + p->size - 16 : names[p->id];
}
static void reply_title(const struct package *p) {
  const char *name = title(p);
  for (unsigned i = 0; i < 4; i++) {
    unsigned word;
    memcpy(&word, name + i * 4, 4);
    seL4_SetMR(4 + i, word);
  }
}
static bool update_catalog(unsigned id, bool remove) {
#ifdef VIOLET_MOTO
  // Each physical device is wired to a process on this board.
  if (remove && id >= STORAGE && id <= POWER) return false;
#endif
  bool known = (id > 0 && id < COUNT && id != PACKAGES) || id == AUDIO || id == OPEN_RT || id == CAMERA;
  known |= id == SENTINEL || id == PROCMGR || (VM_AARCH64 && (id == NET || id == BT || id == FILES || id == FINGERPRINT || id == GPU));
  // The Open Runtime does not run without the Sentinel, the process manager
  // and (AArch64) the network bridge, the Bluetooth service and the file bridge (parse): they stay.
  if (remove && (id == SENTINEL || id == PROCMGR || id == NET || id == BT || id == FILES) && procs[OPEN_RT].package) return false;
#ifdef VIOLET_MOTO
  if (usb_trial_bytes && id != USB_DIAG) return false;
  if (id == USB_DIAG) known = !remove && usb_trial_bytes && usb_trial_generation == generation;
#endif
  if (!known)
    return false;
  if (remove && (!procs[id].package || id == LAUNCHER || id == RUNTIME ||
                 id == TOUCH || id == DISPLAY))
    return false;
  if (!remove && (!valid_inbox() || inbox->id != id))
    return false;
  // No rollback: nothing older than the version running, one that ran healthy
  // since power-on, or one this catalog's floor record remembers.
  if (!remove && !package_floor_installs(id, package_version(inbox)))
    return false;
  unsigned count = 0, length = 0;
  for (unsigned i = 1; i < TOTAL; i++) {
    if (i >= COUNT && i != USB_DIAG && i != AUDIO && i != OPEN_RT && i != CAMERA && i != SENTINEL && i != PROCMGR && i != NET && i != BT && i != FILES && i != FINGERPRINT && i != GPU) continue;
    const struct package *p = i == id ? (remove ? 0 : inbox) : procs[i].package;
    if (!p || i == PACKAGES)
      continue;
    unsigned bytes = sizeof(*p) + p->size + SIGNATURE, aligned = (bytes + 3) & ~3u;
    if (length + aligned + 16 > CATALOG_LIMIT)
      return false;
    memcpy(new_catalog->bytes + length, p, bytes);
    memset(new_catalog->bytes + length + bytes, 0, aligned - bytes);
    length += aligned;
    count++;
  }
  // The floor record keeps the versions seen, including the one being
  // removed or replaced here, in the catalog itself.
  unsigned char floors[FLOOR_RECORD];
  unsigned floor_bytes = package_floor_record(floors, sizeof(floors), id, remove ? 0 : package_version(inbox));
  if (floor_bytes > sizeof(floors) || length + floor_bytes + 16 > CATALOG_LIMIT)
    return false;
  memcpy(new_catalog->bytes + length, floors, floor_bytes);
  length += floor_bytes;
  new_catalog->magic = 0x31544356;
  new_catalog->size = length;
  new_catalog->count = count;
  new_catalog->crc = crc32(new_catalog->bytes, length);
#ifdef VIOLET_MOTO
  if (!procs[STORAGE].ep || (remove && id == STORAGE)) return false;
  seL4_SetMR(0,0x56434d54);
  seL4_SetMR(1,0);
  seL4_SetMR(2,length+16);
  seL4_SetMR(3,volume_bank);
  seL4_MessageInfo_t response=storage_call(14);
  if (seL4_MessageInfo_get_length(response)!=14 || seL4_GetMR(0)!=0) return false;
  volume_bank = seL4_GetMR(2);
  if (volume_bank < 1 || volume_bank > 2) return false;
  memcpy(local_catalog,new_catalog,length+16);
  source = 3;
  package_trial_installed();
  return true;
#else
  if (!volume_commit(new_catalog, length + 16, volume_bank))
    return false;
  package_trial_installed();
  return true;
#endif
}
static void map_shared(seL4_CPtr frame, struct task *t, unsigned va, seL4_CapRights_t rights) {
  ensure_table(t, va);
  unsigned copy = next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH,
                        seL4_CapInitThreadCNode, frame, SEL4_DEPTH, seL4_AllRights));
  check(
      seL4_ARM_Page_Map(copy, t->pd, va, rights,
                        seL4_ARM_Default_VMAttributes | seL4_ARM_ExecuteNever));
}
static void map_lane(seL4_CPtr frame, struct task *t, unsigned va) {
  map_shared(frame, t, va, seL4_AllRights);
}
static void workers(void) {
  static const unsigned slots[] = {2, 4, 3, 5, 6, 8};
  for (unsigned lane = TOUCH; lane <= PACKAGES; lane++) {
    unsigned index = lane - TOUCH, id = FIRST_WORKER + index,
             va = LANE_BASE + index * PAGE;
    if (!procs[lane].package)
      continue;
    struct process *w = &procs[id];
    w->package = procs[RUNTIME].package;
    prepare_process(id);
    unsigned frame = create(ram, seL4_ARM_SmallPageObject);
    map_lane(frame, &bootstrap, va);
    map_lane(frame, &w->task, va);
    map_lane(frame, &procs[RUNTIME].task, va);
    if (lane == RADIO && procs[POWER].package)
      grant(&w->task, 6, procs[POWER].ep, RADIO, false);
    if (lane == POWER)
      grant(&w->task, 4, procs[DISPLAY].ep, RUNTIME, false);
    grant(&w->task, slots[index], procs[lane].ep, RUNTIME, false);
    unsigned wake = create(ram, seL4_NotificationObject);
    grant(&w->task, 14, wake, 0, true);
    grant(&procs[RUNTIME].task, 9 + index, wake, 0, false);
  }
}
static void share_with_open_attrs(seL4_CPtr frame, unsigned va, seL4_ARM_VMAttributes attrs) {
  struct task *t = &procs[OPEN_RT].task;
  if (!t->pd) return;
  ensure_table(t, va);
  unsigned copy = next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH, seL4_CapInitThreadCNode, frame, SEL4_DEPTH,
                        seL4_AllRights));
  check(seL4_ARM_Page_Map(copy, t->pd, va, seL4_AllRights, attrs));
}
static void share_with_open(seL4_CPtr frame, unsigned va) {
  share_with_open_attrs(frame, va, seL4_ARM_ExecuteNever);
}
// Kernel memory for the Open Runtime from any RAM untyped except the one the
// other processes share, so its app objects never crowd them out; with
// `shared`, the shared untyped last.
static seL4_CPtr spare_ram_in(unsigned type, unsigned bits, bool shared) {
#if VM_AARCH64
  // AArch64 boards: the smallest spare untyped first, so the process manager's
  // 32 MiB CSpace takes a 32 MiB untyped (e.g. 0x8c000000 on Moto64, 0xc2000000
  // on Fogona) and leaves the 64 MiB one whole for the apps' kernel memory
  // (OPEN_KERNEL_BITS). 64-bit QEMU the same, for its 0x70000000 range.
  for (unsigned size = bits; size <= seL4_MaxUntypedBits; size++)
    for (unsigned i = 0; i < boot->untyped.end - boot->untyped.start; i++) {
      seL4_CPtr u = boot->untyped.start + i;
      if (boot->untypedList[i].isDevice || u == ram || boot->untypedList[i].sizeBits != size) continue;
      if (next_slot >= boot->empty.end) stop();
      if (!seL4_Untyped_Retype(u, type, bits, seL4_CapInitThreadCNode, 0, 0, next_slot, 1))
        return next_slot++;
    }
#else
  for (unsigned i = 0; i < boot->untyped.end - boot->untyped.start; i++) {
    seL4_CPtr u = boot->untyped.start + i;
    if (boot->untypedList[i].isDevice || u == ram || boot->untypedList[i].sizeBits < bits) continue;
    if (next_slot >= boot->empty.end) stop();
    if (!seL4_Untyped_Retype(u, type, bits, seL4_CapInitThreadCNode, 0, 0, next_slot, 1))
      return next_slot++;
  }
#endif
  // Last, the shared untyped, but never at the cost of booting: 0 means none.
  if (shared && !seL4_Untyped_Retype(ram, type, bits, seL4_CapInitThreadCNode, 0, 0, next_slot, 1))
    return next_slot++;
  return 0;
}
static seL4_CPtr spare_ram(unsigned type, unsigned bits) {
  return spare_ram_in(type, bits, true);
}
#ifdef VIOLET_MOTO
#if VM_AARCH64
// 1 MiB is no frame size on AArch64: a section is 256 pages in consecutive
// slots, all made from one 1 MiB untyped.
enum { SECTION_PAGES = 256 };
static seL4_CPtr section_pages(seL4_CPtr untyped) {
  if (boot->empty.end - next_slot < SECTION_PAGES) stop();
  seL4_CPtr first = next_slot;
  check(seL4_Untyped_Retype(untyped, seL4_ARM_SmallPageObject, 0, seL4_CapInitThreadCNode, 0, 0, next_slot, SECTION_PAGES));
  next_slot += SECTION_PAGES;
  return first;
}
// The network bridge's and the Bluetooth service's heaps (NET_HEAP_BYTES,
// 1 MiB each): 256 fresh, zeroed pages from a spare untyped of exactly that
// size (a used one refuses the retype, so each call takes the next), else
// from a larger spare one (never the shared one); 0 when there is none.
_Static_assert(NET_HEAP_BYTES == SECTION_PAGES * PAGE, "the bridge's heap is one section");
static seL4_CPtr spare_heap_pages(void) {
  for (unsigned i = 0; i < boot->untyped.end - boot->untyped.start; i++) {
    seL4_CPtr u = boot->untyped.start + i;
    if (boot->untypedList[i].isDevice || u == ram || boot->untypedList[i].sizeBits != 20) continue;
    if (boot->empty.end - next_slot < SECTION_PAGES) stop();
    if (!seL4_Untyped_Retype(u, seL4_ARM_SmallPageObject, 0, seL4_CapInitThreadCNode, 0, 0, next_slot, SECTION_PAGES)) {
      seL4_CPtr first = next_slot;
      next_slot += SECTION_PAGES;
      return first;
    }
  }
  seL4_CPtr untyped = spare_ram_in(seL4_UntypedObject, 20, false);
  return untyped ? section_pages(untyped) : 0;
}
// Map a section's pages at `va`: copies of them when `copy` (the originals stay where they are).
static void map_section(seL4_CPtr first, struct task *t, seL4_Word va, seL4_CapRights_t rights,
                        seL4_ARM_VMAttributes attrs, bool copy) {
  for (unsigned k = 0; k < SECTION_PAGES; k++) {
    seL4_CPtr frame = first + k;
    if (copy) {
      frame = next_slot++;
      check(seL4_CNode_Copy(seL4_CapInitThreadCNode, frame, SEL4_DEPTH, seL4_CapInitThreadCNode, first + k, SEL4_DEPTH,
                            seL4_AllRights));
    }
    // Never executable, whatever the caller asks (runtime/open/tests/test_page_rights.py).
    check(seL4_ARM_Page_Map(frame, t->pd, va + (seL4_Word)k * PAGE, rights, attrs | seL4_ARM_ExecuteNever));
  }
}
#endif
// A 1 MiB section from a spare untyped of exactly that size first (several
// are left around the reserved windows), so neither the shared untyped (8 MiB
// on the handset, which the supervisor allocates from to the end) nor a larger
// spare one the Open Runtime asks for is cut into.
static seL4_CPtr spare_section(void) {
#if VM_AARCH64
  for (unsigned i = 0; i < boot->untyped.end - boot->untyped.start; i++) {
    seL4_CPtr u = boot->untyped.start + i;
    if (boot->untypedList[i].isDevice || u == ram || boot->untypedList[i].sizeBits != 20) continue;
    if (boot->empty.end - next_slot < SECTION_PAGES) stop();
    if (!seL4_Untyped_Retype(u, seL4_ARM_SmallPageObject, 0, seL4_CapInitThreadCNode, 0, 0, next_slot, SECTION_PAGES)) {
      seL4_CPtr first = next_slot;
      next_slot += SECTION_PAGES;
      return first;
    }
  }
  seL4_CPtr untyped = spare_ram(seL4_UntypedObject, 20);
  return section_pages(untyped ? untyped : allocate(ram, seL4_UntypedObject, 20));
#else
  for (unsigned i = 0; i < boot->untyped.end - boot->untyped.start; i++) {
    seL4_CPtr u = boot->untyped.start + i;
    if (boot->untypedList[i].isDevice || u == ram || boot->untypedList[i].sizeBits != 20) continue;
    if (next_slot >= boot->empty.end) stop();
    if (!seL4_Untyped_Retype(u, seL4_ARM_SectionObject, 0, seL4_CapInitThreadCNode, 0, 0, next_slot, 1))
      return next_slot++;
  }
  seL4_CPtr section = spare_ram(seL4_ARM_SectionObject, 20);
  return section ? section : create(ram, seL4_ARM_SectionObject);
#endif
}
#endif
// The Open Runtime's two screen surfaces (system/compositor/README.md,
// runtime/open/flip.rs): it draws a frame into one and hands it over, and
// Display, which maps both read-only, copies its rows into scanout or shows
// it as the display engine's hardware layer; the next frame goes into the
// other. Display alone maps scanout. 8 MiB of device memory each that
// nothing else maps (QEMU 0x58000000 and 0x58800000, between the open-app
// pool's two blocks; the handset 0xc6000000 and 0xc6800000, after the /apps
// image inside the window the loader found free), of which the frame and
// its tail words are mapped: three 2 MiB frames on AArch64, five 1 MiB
// sections on AArch32; at 0x08000000 and 0x08800000 in the Open Runtime,
// 0x0a200000 and 0x0aa00000 in Display. Device memory is not cleared: the
// Open Runtime clears its first frame before it shows anything.
enum { OPEN_SURFACE_VA = 0x08000000, DISPLAY_SURFACE_VA = 0x0a200000, SURFACE_STEP = 0x00800000,
       SURFACE_BYTES = 720 * 1600 * 4 + 4096 };
#ifdef VIOLET_FOGONA
enum { FG_VA_OPEN_SURF_BASE = 0x10000000u };
static volatile unsigned fg_open_surf_mapped;
#endif
static void open_surface(unsigned pa, unsigned n) {
  struct task *t = &procs[OPEN_RT].task, *d = &procs[DISPLAY].task;
  if (!t->pd || !d->pd) return;
  seL4_CPtr u = device_untyped(pa, 23);
#if VM_AARCH64
  enum { FRAME_BITS = 21, FRAME_TYPE = seL4_ARM_LargePageObject };
#else
  enum { FRAME_BITS = 20, FRAME_TYPE = seL4_ARM_SectionObject };
#endif
  for (unsigned off = 0; off < SURFACE_BYTES; off += 1u << FRAME_BITS) {
    seL4_CPtr frame = create(u, FRAME_TYPE);
    unsigned copy = next_slot++;
    check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH, seL4_CapInitThreadCNode, frame, SEL4_DEPTH,
                          seL4_AllRights));
    check(seL4_ARM_Page_Map(frame, t->pd, OPEN_SURFACE_VA + n * SURFACE_STEP + off, seL4_AllRights,
                            seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever));
    check(seL4_ARM_Page_Map(copy, d->pd, DISPLAY_SURFACE_VA + n * SURFACE_STEP + off, seL4_CanRead,
                            seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever));
#ifdef VIOLET_FOGONA
    /* Non-cacheable RO mapping in bootstrap so USB 0x55 reads the exact DRAM
     * bytes SSPP_VIG0 scans out (whether CPU-cleaned or GPU-DMA written). */
    unsigned root_copy = next_slot++;
    check(seL4_CNode_Copy(seL4_CapInitThreadCNode, root_copy, SEL4_DEPTH, seL4_CapInitThreadCNode, frame, SEL4_DEPTH,
                          seL4_CanRead));
    check(seL4_ARM_Page_Map(root_copy, bootstrap.pd, FG_VA_OPEN_SURF_BASE + n * SURFACE_STEP + off, seL4_CanRead,
                            seL4_ARM_ExecuteNever));
#endif
  }
#ifdef VIOLET_FOGONA
  fg_open_surf_mapped |= 1u << n;
#endif
}
// How far Open Runtime setup got, and the root CNode's use, for the boot harness.
volatile unsigned open_setup[4], open_fault[6];
#if VM_AARCH64
volatile unsigned last_fault[6];
// Whether this build mapped the process manager's status page at PM_STATUS_VIEW.
static bool pm_status_view;
#endif
// Who maps the socket pages (NET_PAGES, less the Bluetooth pages): the
// network bridge when it runs, otherwise the Open Runtime (`open`).
static inline bool net_page(seL4_Word va) {
  return va >= NET_PAGES && va < NET_PAGES_END && !(va >= NET_BT && va < NET_BT_END);
}
static inline struct task *net_task(struct task *open) {
  return procs[NET].task.pd ? &procs[NET].task : open;
}
// Who maps the HCI pages (BT_HCI): the Bluetooth service when it runs
// (AArch64), otherwise the Open Runtime (AArch32, which runs the host itself).
static inline bool bt_page(seL4_Word va) {
  return va >= BT_HCI && va < BT_HCI_END;
}
static inline struct task *bt_task(struct task *open) {
  return procs[BT].task.pd ? &procs[BT].task : VM_AARCH64 ? 0 : open;
}
// Who maps Storage's window: the file bridge when it runs, else the Open Runtime.
static inline bool files_run(void) { return procs[FILES].task.pd != 0; }
static void give_open(unsigned slot, seL4_CPtr cap) {
  check(seL4_CNode_Copy(procs[OPEN_RT].task.caps, slot, OPEN_BITS, seL4_CapInitThreadCNode, cap, SEL4_DEPTH,
                        seL4_AllRights));
}
static void give_pm(unsigned slot, seL4_CPtr cap) {
  check(seL4_CNode_Copy(procs[PROCMGR].task.caps, slot, PROCMGR_BITS, seL4_CapInitThreadCNode, cap, SEL4_DEPTH,
                        seL4_AllRights));
}
// The process manager's capabilities and the pages it shares with the Open
// Runtime (the pool and the apps' kernel memory follow in open_runtime).
static void procmgr_setup(struct task *t, struct task *pm) {
  give_pm(PM_SLOT_CNODE, pm->caps);
  give_pm(PM_SLOT_PD, pm->pd);
  give_pm(PM_SLOT_ASID, seL4_CapInitThreadASIDPool);
  // Its thread may give app threads the priority every process runs at.
  check(seL4_TCB_SetMCPriority(pm->thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
  give_pm(PM_SLOT_AUTHORITY, pm->thread);
  // It runs while the Open Runtime waits for its answer: at the runtime's priority.
  check(seL4_TCB_SetPriority(pm->thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
  // The endpoint app threads fault to: the Open Runtime receives on it (and
  // mints badged Write|GrantReply copies under MCS), while the process manager
  // only mints badged Write|GrantReply copies into each app's CNode. Neither
  // gets Grant (preventing capability smuggling across the trust boundary),
  // and the process manager gets no Read right.
  seL4_CPtr fault_ep = create(ram, seL4_EndpointObject);
  check(seL4_CNode_Copy(t->caps, OPEN_SLOT_FAULT_EP, OPEN_BITS, seL4_CapInitThreadCNode, fault_ep, SEL4_DEPTH,
                        seL4_CapRights_new(1, 0, 1, 1)));
  check(seL4_CNode_Copy(pm->caps, PM_SLOT_FAULT_EP, PROCMGR_BITS, seL4_CapInitThreadCNode, fault_ep, SEL4_DEPTH,
                        seL4_CapRights_new(1, 0, 0, 1)));
  give_pm(PM_SLOT_RT_CNODE, t->caps);
  give_pm(PM_SLOT_RT_PD, t->pd);
  // The file bridge's heap is the process manager's to map (pages.rs FILES_HEAP_PAGES).
  if (files_run()) give_pm(PM_SLOT_FILES_PD, procs[FILES].task.pd);
  procs[PROCMGR].ep = create(ram, seL4_EndpointObject);
  grant(pm, 1, procs[PROCMGR].ep, 0, true);
  grant(t, OPEN_SLOT_PROCMGR, procs[PROCMGR].ep, OPEN_RUNTIME_BADGE, false);
  for (unsigned i = 0; i < PM_WINDOW_PAGES; i++) {
    unsigned frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(frame, pm, PM_WINDOW + i * PAGE, seL4_AllRights);
    map_shared(frame, t, OPEN_PM_WINDOW + i * PAGE, seL4_AllRights);
  }
  unsigned status = create(ram, seL4_ARM_SmallPageObject);
  map_shared(status, pm, PM_STATUS, seL4_AllRights);
  map_shared(status, t, OPEN_PM_STATUS, seL4_CanRead);
  // Not on Fogona: its supervisor's USB controller pages are at 0x0e000000
  // (fogona_supervisor.h FG_VA_DWC3_C000) and its catalog at 0x09700000.
#if VM_AARCH64 && !defined(VIOLET_FOGONA)
  map_shared(status, &bootstrap, PM_STATUS_VIEW, seL4_CanRead);
  pm_status_view = true;
#endif
}
#ifdef VIOLET_FOGONA
#include "fogona_supervisor.h"
// MDSS VSync interrupt (SM6225 GIC SPI 186 -> INTID 218, level-high) for
// tear-free double-buffered scanout flips in Display, routed to Core 0 (proven
// hardware-IRQ core) which signals `display_note` to wake Display on Core 1.
// Cleared and released on dismantle().
enum { FG_MDSS_GIC_IRQ = 218 };
static seL4_CPtr fg_mdss_irq_handler;
static void fg_mdss_frame_irq(void) {
  if (!display_note || !procs[DISPLAY].task.pd) return;
  if (fg_mdss_root_mapped) {
    *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x010u) = 0u;
    *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x018u) = 0xffffffffu;
    *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x008u) = 0u;
    *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x02cu) = 0xffffffffu;
    *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x01cu) = 0u;
    *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x024u) = 0xffffffffu;
    __asm__ volatile("dsb sy" ::: "memory");
  }
  seL4_CPtr badged = next_slot++, irq = next_slot++;
  check(seL4_CNode_Mint(seL4_CapInitThreadCNode, badged, SEL4_DEPTH,
                        seL4_CapInitThreadCNode, display_note, SEL4_DEPTH,
                        seL4_AllRights, DISPLAY_FRAME_BADGE));
#ifdef CONFIG_ENABLE_SMP_SUPPORT
  unsigned mdss_core = service_core(SERVICE_CORE_DISPLAY, (unsigned)boot->numNodes);
  seL4_Error err = seL4_IRQControl_GetTriggerCore(
      seL4_CapIRQControl, FG_MDSS_GIC_IRQ, 0,
      seL4_CapInitThreadCNode, irq, SEL4_DEPTH, mdss_core);
#else
  seL4_Error err = seL4_IRQControl_GetTrigger(
      seL4_CapIRQControl, FG_MDSS_GIC_IRQ, 0,
      seL4_CapInitThreadCNode, irq, SEL4_DEPTH);
#endif
  if (err) return;
  fg_mdss_irq_handler = irq;
  if (!seL4_IRQHandler_SetNotification(irq, badged)) {
    seL4_CNode_Copy(
        procs[DISPLAY].task.caps, DISPLAY_SLOT_FRAME_IRQ, CAP_BITS,
        seL4_CapInitThreadCNode, irq, SEL4_DEPTH, seL4_AllRights);
  }
}
static void fg_mdss_release(void) {
  fg_mdss_ro_mapped = 0;
  fg_mdss_cb3_mapped = 0;
  fg_open_surf_mapped = 0;
  fg_disp_status_mapped = 0;
  fg_disp_status = 0;
  if (!fg_mdss_root_mapped) return;
  fg_mdss_root_mapped = 0;
  *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x010u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x018u) = 0xffffffffu;
  *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x008u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x02cu) = 0xffffffffu;
  *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x01cu) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_MDP_TOP + 0x024u) = 0xffffffffu;
  /* Restore single-pipe full-screen VIG0 -> FG_PA_FB and unstage DMA0 cleanly. */
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x000u) = (1600u << 16) | 720u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x004u) = (1600u << 16) | 720u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x008u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x00cu) = (1600u << 16) | 720u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x010u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x014u) = FG_PA_FB;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x100u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x104u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x108u) = (1600u << 16) | 720u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x110u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x114u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x118u) = (1600u << 16) | 720u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x120u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x124u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_VIG0 + 0x128u) = (1600u << 16) | 720u;
  *(volatile unsigned *)(FG_VA_MDSS_CTL0 + 0x000u) = fg_mdss_boot_layer0 ? fg_mdss_boot_layer0 : 0x01000002u;
  *(volatile unsigned *)(FG_VA_MDSS_CTL0 + 0x040u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_CTL0 + 0x070u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_CTL0 + 0x0a0u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_CTL0 + 0x0b8u) = 0u;
  *(volatile unsigned *)(FG_VA_MDSS_CTL0 + 0x0fcu) = 0x00010000u;
  __asm__ volatile("dsb sy" ::: "memory");
  *(volatile unsigned *)(FG_VA_MDSS_CTL0 + 0x018u) = (1u << 0) | (1u << 6) | (1u << 11) | (1u << 17);
  __asm__ volatile("dsb sy" ::: "memory");
}
static void fg_touch_release(void) {
  fg_touch_ring_mapped = 0;
  fg_touch_inject_note = 0;
  if (!fg_touch_gpio80_mapped) return;
  fg_touch_gpio80_mapped = 0;
  *(volatile unsigned *)(FG_VA_TLMM_GPIO80 + 0x08u) = 0xe0u;
  *(volatile unsigned *)(FG_VA_TLMM_GPIO80 + 0x0cu) = 0u;
  __asm__ volatile("dsb sy" ::: "memory");
}
#endif
// The Open Runtime builds app processes itself: it gets its own CSpace and
// VSpace, the ASID pool, kernel memory for app objects, a pool of physical
// memory for app pages and, in QEMU, the read-only /apps image.
static void open_runtime(void) {
  struct task *t = &procs[OPEN_RT].task;
  open_setup[0] = 1;
  open_setup[2] = next_slot;
  open_setup[3] = boot->empty.end;
  if (!procs[OPEN_RT].package) return;
  open_setup[0] = 2;
  if (t->cap_bits != OPEN_BITS) return;
  give_open(OPEN_SLOT_CNODE, t->caps);
  give_open(OPEN_SLOT_PD, t->pd);
  struct task *pm = &procs[PROCMGR].task;
  if (!pm->pd || pm->cap_bits != PROCMGR_BITS) return;
  procmgr_setup(t, pm);
  // Its own thread, allowed to give app threads the priority every process
  // runs at and to raise itself above it while it waits for events.
  check(seL4_TCB_SetMCPriority(t->thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
  give_open(OPEN_SLOT_AUTHORITY, t->thread);
#ifdef CONFIG_KERNEL_MCS
  // To give app threads scheduling contexts and move them between tiers:
  // one SchedControl per core (core 0 at OPEN_SLOT_SCHED_CONTROL, cores 1-7
  // from OPEN_SLOT_SCHED_CORES: slots 20-26), which also decides the core a thread runs on.
  give_open(OPEN_SLOT_SCHED_CONTROL, boot->schedcontrol.start);
  for (unsigned core = 1; core < boot->schedcontrol.end - boot->schedcontrol.start && core < 8; core++)
    give_open(OPEN_SLOT_SCHED_CORES + core - 1, boot->schedcontrol.start + core);
#endif
  // Its alarm clock: the nonsecure physical timer (PPI 30), which the kernel
  // lets user mode program, signals a notification bound to its thread. It
  // blocks between app calls and timer expiries instead of polling, and checks
  // at start that the timer fires (docs/8ms-frame-pipeline-rfc.md).
  seL4_CPtr wake = create(ram, seL4_NotificationObject);
  seL4_CPtr badged = next_slot++, handler = next_slot++;
  check(seL4_CNode_Mint(seL4_CapInitThreadCNode, badged, SEL4_DEPTH, seL4_CapInitThreadCNode, wake, SEL4_DEPTH,
                        seL4_AllRights, OPEN_TIMER_BADGE));
  // With the timekeeper running, it owns the timer and signals `badged`.
  // A kernel that keeps the timer from user level, or gives it only to
  // flagged threads (vm.h VM_TIMER_EVERYONE), gives it no timer: it polls.
  if (timekeeper_open(t, wake, badged)) {
  } else
  if (VM_TIMER_EVERYONE && !seL4_IRQControl_Get(seL4_CapIRQControl, OPEN_TIMER_IRQ, seL4_CapInitThreadCNode, handler, SEL4_DEPTH)) {
    open_timer_handler = handler;
    if (!seL4_IRQHandler_SetNotification(handler, badged) && !seL4_TCB_BindNotification(t->thread, wake)) {
      give_open(OPEN_SLOT_TIMER, handler);
      give_open(OPEN_SLOT_WAKE, wake);
    }
  }
  bool display_open_wake_granted = false;
#ifdef VIOLET_FOGONA
  if (procs[DISPLAY].task.pd) {
    grant(&procs[DISPLAY].task, DISPLAY_SLOT_OPEN_WAKE, wake, OPEN_TOUCH_BADGE, false);
    display_open_wake_granted = true;
  }
#endif
#if defined(VIOLET_MOTO) || defined(VIOLET_FOGONA) || (defined(VIOLET_QEMU) && !defined(VIOLET_FOGONA) && VM_AARCH64 && !defined(VIOLET_TEST_ISOLATION))
  // Touch interrupts (services/touch/events.c): the controller's interrupt line
  // (Moto EINT 10 -> GIC 203; Fogona TLMM summary GPIO80 -> GIC 259; QEMU
  // PL011 UART0 RX/RT doorbell -> GIC 33) reaches Touch's bound notification.
  // Touch reads each report (or VSHM doorbell) as it arrives and signals
  // Display's notification (and on QEMU VSHM cmd/bulk doorbells, OPEN_RT via
  // TOUCH_SLOT_SHM_WAKE without waking Display or leaking timing). While nothing
  // covers the Open Runtime's rows Display passes the signal on to the Open
  // Runtime's, which asks Display for its touches; while the lock screen, the
  // pad or a prompt is up it reads them itself and the Open Runtime is not
  // woken. (Without Display's notification Touch signals the Open Runtime.)
  // The mark in word 0 tells Touch its capabilities are in place.
  if (procs[TOUCH].package) {
    unsigned ring = create(ram, seL4_ARM_SmallPageObject);
#ifdef VIOLET_FOGONA
    unsigned touch_ring_va = FG_VA_TOUCH_RING;
#else
    unsigned touch_ring_va = TOUCH_RING_VA;
#endif
    map_shared(ring, &procs[TOUCH].task, 0x09007000, seL4_AllRights);
    if (procs[DISPLAY].task.pd)
      map_shared(ring, &procs[DISPLAY].task, 0x09807000, seL4_CanRead);
    map_shared(ring, &bootstrap, touch_ring_va, seL4_AllRights);
    volatile unsigned *ring_words = (volatile unsigned *)(unsigned long)touch_ring_va;
    for (unsigned i = 0; i < 1024; i++) ring_words[i] = 0;
#ifdef VIOLET_MOTO
    touch_heartbeat = ring_words + TOUCH_HEARTBEAT;
#endif
#ifdef VIOLET_FOGONA
    fg_touch_ring_mapped = 1;
#endif
    seL4_CPtr notification = create(ram, seL4_NotificationObject);
    seL4_CPtr badged_touch = next_slot++, irq = next_slot++;
    check(seL4_CNode_Mint(seL4_CapInitThreadCNode, badged_touch, SEL4_DEPTH, seL4_CapInitThreadCNode,
                          notification, SEL4_DEPTH, seL4_AllRights, TOUCH_IRQ_BADGE));
#ifdef CONFIG_ENABLE_SMP_SUPPORT
    if (!seL4_IRQControl_GetTriggerCore(seL4_CapIRQControl, TOUCH_GIC_IRQ, 0, seL4_CapInitThreadCNode, irq, SEL4_DEPTH,
                                        service_core(SERVICE_CORE_TOUCH, (unsigned)boot->numNodes))) {
#else
    if (!seL4_IRQControl_GetTrigger(seL4_CapIRQControl, TOUCH_GIC_IRQ, 0, seL4_CapInitThreadCNode, irq, SEL4_DEPTH)) {
#endif
      touch_irq_handler = irq;
      if (!seL4_IRQHandler_SetNotification(irq, badged_touch) &&
          !seL4_TCB_BindNotification(procs[TOUCH].task.thread, notification)) {
        check(seL4_CNode_Copy(procs[TOUCH].task.caps, TOUCH_SLOT_IRQ, CAP_BITS, seL4_CapInitThreadCNode,
                              irq, SEL4_DEPTH, seL4_AllRights));
        if (display_note) {
          grant(&procs[TOUCH].task, TOUCH_SLOT_OPEN, display_note, DISPLAY_TOUCH_BADGE, false);
          if (!display_open_wake_granted && procs[DISPLAY].task.pd) {
            grant(&procs[DISPLAY].task, DISPLAY_SLOT_OPEN_WAKE, wake, OPEN_TOUCH_BADGE, false);
            display_open_wake_granted = true;
          }
        } else {
          grant(&procs[TOUCH].task, TOUCH_SLOT_OPEN, wake, OPEN_TOUCH_BADGE, false);
        }
#if defined(VIOLET_QEMU) && !defined(VIOLET_FOGONA) && VM_AARCH64
        grant(&procs[TOUCH].task, TOUCH_SLOT_SHM_WAKE, wake, OPEN_SHM_BADGE, false);
#endif
#ifdef VIOLET_FOGONA
        seL4_CPtr badged_inject = next_slot++;
        check(seL4_CNode_Mint(seL4_CapInitThreadCNode, badged_inject, SEL4_DEPTH,
                              seL4_CapInitThreadCNode, notification, SEL4_DEPTH,
                              seL4_AllRights, TOUCH_INJECT_BADGE));
        fg_touch_inject_note = badged_inject;
#endif
        // Its own thread: it rises to TOUCH_EVENT_PRIORITY once its
        // controller is ready, so a report is read as soon as it arrives.
        check(seL4_TCB_SetMCPriority(procs[TOUCH].task.thread, seL4_CapInitThreadTCB, TOUCH_EVENT_PRIORITY));
        check(seL4_CNode_Copy(procs[TOUCH].task.caps, TOUCH_SLOT_TCB, CAP_BITS, seL4_CapInitThreadCNode,
                              procs[TOUCH].task.thread, SEL4_DEPTH, seL4_AllRights));
        ring_words[0] = 0x31515249; // "IRQ1"
      }
    }
  }
#endif
  (void)display_open_wake_granted;
#ifdef VIOLET_QEMU
  seL4_CPtr kernel_memory = spare_ram(seL4_UntypedObject, OPEN_KERNEL_BITS);
  if (!kernel_memory) kernel_memory = spare_ram(seL4_UntypedObject, OPEN_KERNEL_BITS - 1);
#else
  // The handset: 8 MiB only from a spare untyped, never out of the shared one
  // the supervisor keeps allocating from (frames, restarts); otherwise the
  // 4 MiB it always had, spare first, then shared.
  seL4_CPtr kernel_memory = spare_ram_in(seL4_UntypedObject, OPEN_KERNEL_BITS, false);
  if (!kernel_memory) kernel_memory = spare_ram(seL4_UntypedObject, OPEN_KERNEL_BITS - 1);
#endif
  // The apps' kernel memory is the process manager's; the Open Runtime keeps
  // a little for its own objects. On Fogona, place PROCMGR's pool/view page
  // tables (~5 MiB for the 2 GiB pool) in a separate 8 MiB untyped so all
  // 64 MiB of PM_SLOT_KERNEL stays aligned (16 x 4 MiB), then add 32 + 16 + 16
  // MiB of spare untypeds (strictly never from shared `ram`) for 32 x 4 MiB
  // total app kernel slices.
  if (kernel_memory) give_pm(PM_SLOT_KERNEL, kernel_memory);
#ifdef VIOLET_FOGONA
  seL4_CPtr table_memory = spare_ram_in(seL4_UntypedObject, 23, false);
  if (!table_memory) table_memory = spare_ram(seL4_UntypedObject, 23);
  if (table_memory) give_pm(PM_SLOT_TABLES, table_memory);
  seL4_CPtr kernel_memory2 = spare_ram_in(seL4_UntypedObject, 25, false);
  if (kernel_memory2) give_pm(PM_SLOT_KERNEL2, kernel_memory2);
  seL4_CPtr kernel_memory3 = spare_ram_in(seL4_UntypedObject, 24, false);
  if (kernel_memory3) give_pm(PM_SLOT_KERNEL3, kernel_memory3);
  seL4_CPtr kernel_memory4 = spare_ram_in(seL4_UntypedObject, 24, false);
  if (kernel_memory4) give_pm(PM_SLOT_KERNEL4, kernel_memory4);
#endif
  seL4_CPtr own_kernel = spare_ram(seL4_UntypedObject, OPEN_OWN_KERNEL_BITS);
  if (own_kernel) give_open(OPEN_SLOT_KERNEL, own_kernel);
#ifdef VIOLET_QEMU
#ifdef VIOLET_FOGONA
  fogona_open_memory(t);
#else
  // The image QEMU loads at 0x4a000000, read-only at 0x10000000, then the pool.
  mapping = t;
#if VM_AARCH64
  device_attrs = seL4_ARM_PageCacheable;
#endif
  for (unsigned off = 0; off < 0x06000000; off += 0x01000000)
    map_device_rights(0x4a000000 + off, 0x10000000 + off, 24, seL4_CanRead);
#if VM_AARCH64
  device_attrs = 0;
#endif
  // 128 MiB at 0x50000000 (the block ends at a hole at 0x5f000000) and 256 MiB
  // at 0x60000000, below the framebuffer. The Open Runtime cuts them into pages.
  give_pm(PM_SLOT_POOL, device_untyped(0x50000000, 27));
  open_surface(0x58000000, 0);
  open_surface(0x58800000, 1);
#if VM_AARCH64
  // Live hot-swap of built-in apps from the Mac (runtime/open/hotswap.rs,
  // VHSP): 16 MiB of guest RAM after the surfaces, a header page and the
  // program, at 0x18000000 in the Open Runtime, cached (the host writes it
  // through guest.ram, which QEMU shares with the Mac), never executable.
  // The emulator only: the handsets have no such window. A read-only copy of
  // its first frame in the Open Runtime's slot 32 (above REPLY_SLOT = 31 and
  // below SLOT_DYNAMIC = 64, clear of TK_WAIT_SLOT = 29 / TK_KICK_SLOT = 30)
  // says it is mapped (the runtime probes the slot before it touches the window).
  enum { OPEN_SLOT_HOTSWAP = 32 };
  mapping = t;
  device_attrs = seL4_ARM_PageCacheable;
  map_device_rights(0x59000000, 0x18000000, 24, seL4_AllRights);
  device_attrs = 0;
  check(seL4_CNode_Copy(t->caps, OPEN_SLOT_HOTSWAP, OPEN_BITS, seL4_CapInitThreadCNode, WINDOW_FIRST, SEL4_DEPTH,
                        seL4_CanRead));
#endif
  give_pm(PM_SLOT_POOL + 1, device_untyped(0x60000000, 28));
#endif
#else
  // The loader leaves "OPEN" at 0x43ffffec after staging the image at
  // 0xc0000000, when no live reservation touches 0xc0000000-0xdfffffff.
  open_setup[0] = 3;
#ifdef VIOLET_MOTO
  // The loader's verdict and image size, for USB.
  ((volatile unsigned *)0x09202000)[48] = ((volatile unsigned *)0x09f00000)[0xfffec / 4];
  ((volatile unsigned *)0x09202000)[49] = ((volatile unsigned *)0x09f00000)[0xfffe8 / 4];
  ((volatile unsigned *)0x09202000)[50] = ((volatile unsigned *)0x09f00000)[0xfffe4 / 4];
  ((volatile unsigned *)0x09202000)[51] = ((volatile unsigned *)0x09f00000)[0xfffe0 / 4];
  ((volatile unsigned *)0x09202000)[52] = ((volatile unsigned *)0x09f00000)[0xfffdc / 4];
  ((volatile unsigned *)0x09202000)[53] = ((volatile unsigned *)0x09f00000)[0xfffd8 / 4];
  // The AArch64 loader's "EL" word: the level LK entered at (word 54, USB request 0x59).
  ((volatile unsigned *)0x09202000)[54] = VM_AARCH64 ? ((volatile unsigned *)0x09f00000)[0xfffd0 / 4] : 0;
  // And why it could not open the boot history, if it could not (words 61-64).
  for (unsigned i = 0; i < 4; i++)
    ((volatile unsigned *)0x09202000)[61 + i] = VM_AARCH64 ? ((volatile unsigned *)0x09f00000)[0xfffc0 / 4 + i] : 0;
  // The AArch64 loader's verified-boot word: "VB" and the version it accepted (word 65).
  ((volatile unsigned *)0x09202000)[65] = VM_AARCH64 ? ((volatile unsigned *)0x09f00000)[0xfffbc / 4] : 0;
  // And its "SL" word: the boot slot LK started (word 66; mark_running_slot).
  ((volatile unsigned *)0x09202000)[66] = VM_AARCH64 ? ((volatile unsigned *)0x09f00000)[0xfffb8 / 4] : 0;
  // SMP (AArch64 loader): its notes at 0x43fffc00 (loader64.S SMP_NOTES),
  // sixteen blocks of eight words, core n at n: each core's PSCI CPU_ON
  // answer (0 is success), its "UP" mark once it reached EL1 ("MM" with its
  // MMU on), how far its entry got and, in a probe image, its first
  // exception (words 96-127, USB request 0x5b), then all 128 words (words
  // 128-255, request 0x5c). The kernel waited for every core it is built
  // for, so a boot that gets here had them all.
  for (unsigned i = 0; i < 128; i++) {
    unsigned note = VM_AARCH64 ? ((volatile unsigned *)0x09f00000)[0xffc00 / 4 + i] : 0;
    if (i < 8) ((volatile unsigned *)0x09202000)[96 + i] = note;            // block 0: CPU_ON
    else if (i >= 16 && i < 40) ((volatile unsigned *)0x09202000)[88 + i] = note; // blocks 2-4: up, step, exception
    ((volatile unsigned *)0x09202000)[128 + i] = note;
  }
  // The live reservations the loader saw (boot/loader/loader.c
  // reserved_handoff, 128 words at 0x43fff800): words 256-383, request 0x5d.
  for (unsigned i = 0; i < 128; i++)
    ((volatile unsigned *)0x09202000)[256 + i] = VM_AARCH64 ? ((volatile unsigned *)0x09f00000)[0xff800 / 4 + i] : 0;
#endif
  if (((volatile unsigned *)0x09f00000)[0xfffec / 4] == 0x4e45504f) {
    open_setup[0] = 4;
    mapping = t;
    for (unsigned off = 0; off < 0x06000000; off += 0x01000000)
      map_device_rights(0xc0000000 + off, 0x10000000 + off, 24, seL4_CanRead);
    open_surface(0xc6000000, 0);
    open_surface(0xc6800000, 1);
    open_setup[0] = 5;
#if VM_AARCH64
    // The 2 GiB pool (moto_pool.h): the pieces in the open apps' window now,
    // after the surfaces; those above Camera's frames in open_pool_high.
    unsigned pool_free = moto_pool_free();
    moto_pool_make(0xc7000000, 0xe0000000, pool_free);
    for (unsigned i = 0; i < MOTO_POOL_PIECES; i++)
      if (moto_pool_cap[i] && (pool_free >> i & 1)) give_pm(PM_SLOT_POOL + i, moto_pool_cap[i]);
#else
    give_pm(PM_SLOT_POOL, device_untyped(0xd0000000, 28));
#endif
    open_setup[0] = 6;
  }
  // Open apps' sockets ("NET2", runtime/open/net.rs): a control page, 32 slot
  // headers and 24 KiB of rings a slot, 0xd0000 bytes served by Radio at
  // 0x0b000000 and used by the Open Runtime at 0x09400000. In 64 KiB frames,
  // but 4 KiB pages after the Bluetooth pages, which sit at +0x40000 in both,
  // and in the first 64 KiB: the control page is filled here. Its word 5 says
  // how much is mapped, so a Radio package never serves a slot whose rings a
  // supervisor (an older one says nothing) did not map.
#if VM_AARCH64
  // On AArch64 each slot's receive ring is 64 KiB (net.rs `wide_sockets`,
  // sockets.c VIOLET_WIDE_SOCKETS), 0x24d000 bytes in all. Those pages come
  // from spare 1 MiB untypeds (spare_heap_pages), so the 8 MiB shared one is
  // not cut into; from the shared one only when no spare one is left.
  static const unsigned net_mapped[6] = {0, 0, 0, 0, 0, NET_EXTENT};
  seL4_CPtr net_section = 0;
  unsigned net_taken = SECTION_PAGES, net_spare = 1;
#else
  static const unsigned net_mapped[6] = {0, 0, 0, 0, 0, NET_EXTENT};
#endif
  for (unsigned off = 0; off < NET_EXTENT;) {
    if (off == 0x40000) off = 0x43000;
    // (AArch64 has no 64 KiB frame, its large page is 2 MiB: pages throughout.)
    unsigned large = !VM_AARCH64 && off >= 0x10000 && !(off & 0xffff);
#if VM_AARCH64
    if (net_taken == SECTION_PAGES && net_spare) {
      net_section = spare_heap_pages();
      net_spare = net_section != 0;
      net_taken = 0;
    }
    unsigned frame = net_spare ? net_section + net_taken++ : create(ram, seL4_ARM_SmallPageObject);
#else
    unsigned frame = create(ram, large ? seL4_ARM_LargePageObject : seL4_ARM_SmallPageObject);
#endif
    if (!off) fill_frame(frame, (const unsigned char *)net_mapped, sizeof net_mapped);
    map_shared(frame, &procs[RADIO].task, 0x0b000000 + off, seL4_AllRights);
    // The network bridge's when it runs (AArch64), else the Open Runtime's.
    map_shared(frame, net_task(t), 0x09400000 + off, seL4_AllRights);
    off += large ? 0x10000 : PAGE;
  }
  // Bluetooth HCI for open apps (runtime/open/hci.rs): a control page with the
  // command ring and an event ring, served by Radio at 0x0b040000 (bt.rs) and
  // used at 0x09440000 by the Bluetooth service (AArch64; the 32-bit Open
  // Runtime runs the host itself and maps them). A third page, Radio's
  // alone, holds the STP frame being received.
  struct task *hci = bt_task(t);
  for (unsigned i = 0; i < 3; i++) {
    unsigned frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(frame, &procs[RADIO].task, 0x0b040000 + i * PAGE, seL4_AllRights);
    if (i < 2 && hci) map_shared(frame, hci, BT_HCI + i * PAGE, seL4_AllRights);
  }
  // Installs over USB: a control page and a 64 KiB data window, written by USB
  // Diagnostics at 0x09210000 and appended to /apps by the Open Runtime at 0x09500000.
  for (unsigned i = 0; i < 17; i++) {
    unsigned frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(frame, &procs[USB_DIAG].task, 0x09210000 + i * PAGE, seL4_AllRights);
    map_shared(frame, t, 0x09500000 + i * PAGE, seL4_AllRights);
  }
  // USB Diagnostics reads the Open Runtime's log and passes launch requests.
  unsigned log_frame = create(ram, seL4_ARM_SmallPageObject);
  map_shared(log_frame, t, 0x09000000, seL4_AllRights);
  map_shared(log_frame, &procs[USB_DIAG].task, 0x09205000, seL4_CanRead);
  unsigned request_frame = create(ram, seL4_ARM_SmallPageObject);
  map_shared(request_frame, &procs[USB_DIAG].task, 0x09206000, seL4_AllRights);
  map_shared(request_frame, t, 0x09001000, seL4_CanRead);
#endif
  // Installed apps (runtime/open/appstore.rs) and /data (Storage's
  // filesystem server): a 64 KiB window through which Storage reads and
  // writes, at 0x0d300000 in Storage and, when it runs (AArch64), at
  // FILES_STORAGE_WINDOW in the file bridge only; else at 0x09130000 in the
  // Open Runtime.
  if (procs[STORAGE].task.pd)
    for (unsigned i = 0; i < 16; i++) {
      unsigned frame = create(ram, seL4_ARM_SmallPageObject);
      map_shared(frame, &procs[STORAGE].task, 0x0d300000 + i * PAGE, seL4_AllRights);
      if (files_run())
        map_shared(frame, &procs[FILES].task, FILES_STORAGE_WINDOW + i * PAGE, seL4_AllRights);
      else
        map_shared(frame, t, 0x09130000 + i * PAGE, seL4_AllRights);
    }
  grant(t, OPEN_SLOT_RUNTIME, procs[RUNTIME].ep, OPEN_RUNTIME_BADGE, false);
  grant(t, OPEN_SLOT_DISPLAY, procs[DISPLAY].ep, OPEN_RT, false);
  open_setup[0] = 9;
  open_setup[1] = next_slot;
#ifdef VIOLET_MOTO
  for (unsigned i = 0; i < 2; i++) ((volatile unsigned *)0x09202000)[46 + i] = open_setup[i];
#endif
}
// Camera's frame memory, 4 MiB at 0x0b000000 in Camera and, read-only, at
// 0x0b000000 in the Open Runtime. On the handset it is physical 0xe0000000,
// which CAMSV writes; the loader leaves "CAMM" at 0x43ffffd4 when no
// reservation touches it. Both map it cacheable: Camera holds the (mapped)
// frame capabilities in its slots from 8 and invalidates each slot's lines
// once CAMSV has written a frame there, before publishing it. On AArch32 those
// are four 1 MiB sections (slots 8-11); on AArch64, which has no 1 MiB frame,
// two 2 MiB frames (slots 8-9): both addresses are 2 MiB aligned
// (targets/moto-g-pure/camera.rs FRAME_BITS). In QEMU Camera draws its frames
// itself, into guest RAM at 0x78000000.
// (The windows as the AArch32 board files describe them are the literal
// 1 MiB calls below, which targets/board checks; on AArch64 each even
// section's call maps that section and the next as one frame.)
enum { CAMERA_FRAME_SLOT = 8, CAMERA_FRAME_BITS = VM_AARCH64 ? 21 : 20 };
static void camera_frames(void) {
  if (!procs[CAMERA].package) return;
  seL4_ARM_VMAttributes attrs = seL4_ARM_ExecuteNever;
  for (unsigned off = 0; off < 0x400000; off += 0x100000) {
    seL4_CPtr frame;
    if (off & ((1u << CAMERA_FRAME_BITS) - 1)) continue;
#if VM_AARCH64
    seL4_Word frame_va = 0x0b000000 + off;
#endif
#ifdef VIOLET_MOTO
    if (((volatile unsigned *)0x09f00000)[0xfffd4 / 4] != 0x4d4d4143) return;
#if VM_AARCH64
    seL4_Word frame_pa = 0xe0000000u + off;
    device(CAMERA, frame_pa, frame_va, CAMERA_FRAME_BITS);
#else
    device(CAMERA, 0xe0000000 + off, 0x0b000000 + off, 20);
#endif
    // One frame either way (a section, or a 2 MiB frame on AArch64).
    if (WINDOW_COUNT != 1) stop();
    frame = WINDOW_FIRST;
    attrs = seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever;
    check(seL4_ARM_Page_Unmap(frame));
    check(seL4_ARM_Page_Map(frame, procs[CAMERA].task.pd, 0x0b000000 + off, seL4_AllRights, attrs));
#else
    // Guest RAM the kernel does not manage, after the open-app pool (and
    // below the framebuffer), so the 64 MiB the kernel has stay for objects.
#if VM_AARCH64
#ifdef VIOLET_FOGONA
    fogona_camera_frame(off, frame_va, CAMERA_FRAME_BITS, &frame);
    attrs = seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever;
#else
    seL4_Word frame_pa = 0x78000000u + off;
    device_attrs = seL4_ARM_PageCacheable;
    device(CAMERA, frame_pa, frame_va, CAMERA_FRAME_BITS);
    device_attrs = 0;
    frame = WINDOW_FIRST;
    attrs = seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever;
#endif
#else
    device(CAMERA, 0x78000000 + off, 0x0b000000 + off, 20);
    frame = WINDOW_FIRST;
#endif
#endif
    struct task *t = &procs[OPEN_RT].task;
#if VM_AARCH64
    // The window's frames (WINDOW_COUNT of WINDOW_STEP bytes).
    for (unsigned k = 0; t->pd && k < WINDOW_COUNT; k++) {
      unsigned copy = next_slot++;
      check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH, seL4_CapInitThreadCNode, frame + k, SEL4_DEPTH,
                            seL4_AllRights));
      check(seL4_ARM_Page_Map(copy, t->pd, 0x0b000000 + off + k * WINDOW_STEP, seL4_CanRead, attrs));
    }
#else
    if (t->pd) {
      unsigned copy = next_slot++;
      check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH, seL4_CapInitThreadCNode, frame, SEL4_DEPTH,
                            seL4_AllRights));
      check(seL4_ARM_Page_Map(copy, t->pd, 0x0b000000 + off, seL4_CanRead, attrs));
    }
#endif
#ifdef VIOLET_MOTO
    check(seL4_CNode_Move(procs[CAMERA].task.caps, CAMERA_FRAME_SLOT + (off >> CAMERA_FRAME_BITS), CAP_BITS,
                          seL4_CapInitThreadCNode, frame, SEL4_DEPTH));
#endif
  }
}
#if defined(VIOLET_MOTO) && VM_AARCH64
// Storage's DMA window (targets/moto-g-pure/emmc.rs `dma`): 68 KiB of DRAM at
// physical 0xe0400000, after Camera's frames and below the pool pieces above
// them, so its device frames come out of the untyped in address order here.
// The first page holds the eMMC controller's descriptors, the other sixteen
// the 64 KiB a multi-block run moves. Mapped cacheable at 0x0a010000 in
// Storage alone, which cleans and invalidates the lines by address around
// each transfer (`dc civac`, allowed at EL0 as Display's `dc cvac` is). Only
// when the loader left "SDMA" at 0x43ffffac (no reservation touches it).
// A page Storage reads at 0x0a00f000 says whether it is there: "SDMA", the
// physical address and the page count, or zeros; Storage then moves data by
// programmed I/O as before. Its words 3 and 4 pass on the loader's "ISAR"
// and ID_AA64ISAR0_EL1 (0x43ffffa4), which EL0 cannot read: whether XTS may
// use the AES instructions (services/storage/crypt/aes.rs).
static void storage_dma(void) {
  if (!procs[STORAGE].task.pd) return;
  volatile unsigned *handoff = (volatile unsigned *)0x09f00000;
  unsigned info[5] = {0, 0, 0, handoff[0xfffa4 / 4], handoff[0xfffa8 / 4]};
  if (handoff[0xfffac / 4] == 0x414d4453) {
    for (unsigned off = 0; off < 0x11000; off += PAGE) {
      device(STORAGE, 0xe0400000 + off, 0x0a010000 + off, 12);
      seL4_CPtr frame = WINDOW_FIRST;
      check(seL4_ARM_Page_Unmap(frame));
      check(seL4_ARM_Page_Map(frame, procs[STORAGE].task.pd, 0x0a010000 + off, seL4_AllRights,
                              seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever));
    }
    info[0] = 0x414d4453;
    info[1] = 0xe0400000;
    info[2] = 0x11000 / PAGE;
  }
  unsigned frame = create(ram, seL4_ARM_SmallPageObject);
  fill_frame(frame, (const unsigned char *)info, sizeof info);
  map_shared(frame, &procs[STORAGE].task, 0x0a00f000, seL4_CanRead);
}
#endif
#ifdef VIOLET_MOTO
#include "loadmeter.h"
#endif
static void wire(void) {
  build_group();
#ifdef CONFIG_KERNEL_MCS
  root_reply = create(ram, seL4_ReplyObject);
#endif
#ifdef VIOLET_QEMU
#ifdef VIOLET_FOGONA
  fogona_wire_devices();
#else
  // Device untypeds must be consumed in ascending physical address order.
  for (unsigned i = 0; i < sizeof(devices) / sizeof(*devices); i++) {
    unsigned bits = devices[i].bits ? devices[i].bits : 12;
#if VM_AARCH64
    device_attrs = devices[i].pa >= 0x40000000 ? seL4_ARM_PageCacheable : 0;
#endif
    // A 64 KiB frame waits unmapped (made at one spare address here) for its process.
    device(0, devices[i].pa,
           bits == 16 ? 0x0c0f0000 : devices[i].id ? 0x0c000000 + i * PAGE : devices[i].va, bits);
#if VM_AARCH64
    devices[i].frame = WINDOW_FIRST;
    devices[i].pieces = WINDOW_COUNT;
    devices[i].piece_bits = window_bits;
    if (bits == 16)
      for (unsigned k = 0; k < devices[i].pieces; k++) check(seL4_ARM_Page_Unmap(devices[i].frame + k));
#else
    devices[i].frame = next_slot - 1;
    if (bits == 16) check(seL4_ARM_Page_Unmap(devices[i].frame));
#endif
  }
#if VM_AARCH64
  device_attrs = seL4_ARM_PageCacheable;
#endif
  report = device(0, 0x49300000, 0x09100000, 12);
#if VM_AARCH64
  // 2 MiB windows, for a catalog up to CATALOG_LIMIT; tools/run.py loads the staged and previous catalogs
  // and the inbox at these addresses. The inbox holds one package.
  const struct archive *staged = device(0, 0x49400000, 0x09400000, 21);
  const struct archive *previous = device(0, 0x49600000, 0x09600000, 21);
  inbox = device(0, 0x49800000, 0x09800000, 20);
  local_catalog = device(0, 0x49a00000, 0x09a00000, 21);
  new_catalog = device(0, 0x49c00000, 0x09c00000, 21);
  device_attrs = 0;
#else
  // AArch32 sections are 1 MiB, so map each catalog as two adjacent sections.
  const struct archive *staged = device(0, 0x49400000, 0x09400000, 20);
  device(0, 0x49500000, 0x09500000, 20);
  const struct archive *previous = device(0, 0x49600000, 0x09600000, 20);
  device(0, 0x49700000, 0x09700000, 20);
  inbox = device(0, 0x49800000, 0x09800000, 20);
  local_catalog = device(0, 0x49a00000, 0x09a00000, 20);
  device(0, 0x49b00000, 0x09b00000, 20);
  new_catalog = device(0, 0x49c00000, 0x09c00000, 20);
  device(0, 0x49d00000, 0x09d00000, 20);
#endif
  if (!generation || source == 3)
    source = staged->magic ? 1 : 0;
  if (source == 1 && !parse(staged, CATALOG_LIMIT))
    source = 2;
  if (source == 2 && !parse(previous, CATALOG_LIMIT))
    source = 0;
  volume_bank = volume_load(local_catalog);
  if (volume_bank && parse(local_catalog, CATALOG_LIMIT))
    source = 3;
#endif
#else
  report = handset_report;
  factory_usb = procs[USB_DIAG].package;
  check(!factory_usb);
  // 0x43c00000-0x43e00000: the installed catalog the loader read from its
  // bank (up to CATALOG_LIMIT), then the USB trial's scratch, then the
  // loader's bank word in the last word.
  local_catalog = device(0,0x43c00000,0x0d000000,20);
  device(0,0x43d00000,0x0d100000,20);
  usb_scratch = (unsigned char *)local_catalog + CATALOG_LIMIT;
  // The largest upload (a SERVICE_WINDOW image with its header and signature).
  _Static_assert(0x200000 - 4 - CATALOG_LIMIT >= 24 + SERVICE_WINDOW + 80, "the USB trial scratch is too small");
  // The catalog being composed: 2 MiB of RAM, made again each generation as
  // the inbox is, from spare untypeds (spare_section).
  for (unsigned i = 0; i < 2; i++) {
    catalog_candidate_frame[i] = spare_section();
#if VM_AARCH64
    map_section(catalog_candidate_frame[i], &bootstrap, 0x0d400000 + i * 0x100000, seL4_AllRights,
                seL4_ARM_Default_VMAttributes|seL4_ARM_ExecuteNever, false);
#else
    check(seL4_ARM_Page_Map(catalog_candidate_frame[i], bootstrap.pd, 0x0d400000 + i * 0x100000, seL4_AllRights,
                            seL4_ARM_Default_VMAttributes|seL4_ARM_ExecuteNever));
#endif
  }
  new_catalog = (void *)0x0d400000;
  if (!generation) volume_bank = *(volatile unsigned *)0x0d1ffffc;
  source = volume_bank>=1 && volume_bank<=2 && parse(local_catalog,CATALOG_LIMIT) ? 3 : 0;
  if (!source) volume_bank=0;
#if VM_AARCH64
  map_section(section_pages(allocate(ram, seL4_UntypedObject, 20)), &bootstrap, 0x0d200000, seL4_AllRights,
              seL4_ARM_Default_VMAttributes|seL4_ARM_ExecuteNever, false);
#else
  unsigned upload_frame = create(ram,seL4_ARM_SectionObject);
  check(seL4_ARM_Page_Map(upload_frame,bootstrap.pd,0x0d200000,seL4_AllRights,
                          seL4_ARM_Default_VMAttributes|seL4_ARM_ExecuteNever));
#endif
  inbox = (const void *)0x0d200000;
  upload_size = uploaded = 0;
  package_authorized = signature_started = false;
#endif
  // The install floors of the catalog that starts now: its packages and, for
  // an installed catalog, its floor record. They replace the last catalog's,
  // and become permanent (until power-off) once this one has run healthy.
  package_floor_begin();
  for (unsigned id = 1; id < TOTAL; id++)
    if ((id < COUNT || id == USB_DIAG || id == AUDIO || id == OPEN_RT || id == CAMERA || id == SENTINEL || id == PROCMGR || id == NET || id == BT || id == FILES || id == GPU) &&
        id != PACKAGES && procs[id].package)
      package_floor_ran(id, package_version(procs[id].package));
  if (source && catalog_floors)
    package_floor_load(catalog_floors, catalog_floor_bytes);
  report[3] = source;
  __sync_synchronize();
  report[2] = ++generation;
  procs[PACKAGES].package = &recovery_manager;
  life = create(ram, seL4_EndpointObject);
  for (unsigned id = 1; id < COUNT; id++) {
    if (!procs[id].package)
      continue;
    prepare_process(id);
    if (id >= RUNTIME && id <= PACKAGES) {
      procs[id].ep = create(ram, seL4_EndpointObject);
      grant(&procs[id].task, id == STORAGE ? 2 : 1, procs[id].ep, 0, true);
    }
  }
  // Before Audio, which shares its PCM ring with the Open Runtime.
  prepare_process(OPEN_RT);
  // Its apps' memory (open_runtime gives it the pool).
  prepare_process(PROCMGR);
  if (procs[SENTINEL].package) {
    // Only the Open Runtime calls the Sentinel, and the Sentinel calls nobody.
    prepare_process(SENTINEL);
    procs[SENTINEL].ep = create(ram, seL4_EndpointObject);
    grant(&procs[SENTINEL].task, 1, procs[SENTINEL].ep, 0, true);
    // It runs only while the Open Runtime waits for its answer, and must not
    // wait behind app threads (120) for the CPU: the Open Runtime's own priority.
    check(seL4_TCB_SetPriority(procs[SENTINEL].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
    if (procs[OPEN_RT].task.pd) {
      grant(&procs[OPEN_RT].task, OPEN_SLOT_SENTINEL, procs[SENTINEL].ep, OPEN_RUNTIME_BADGE, false);
      for (unsigned i = 0; i < SENTINEL_WINDOW_PAGES; i++) {
        unsigned request = create(ram, seL4_ARM_SmallPageObject);
        map_shared(request, &procs[OPEN_RT].task, OPEN_SENTINEL_REQUEST + i * PAGE, seL4_AllRights);
        map_shared(request, &procs[SENTINEL].task, SENTINEL_REQUEST + i * PAGE, seL4_CanRead);
        unsigned reply = create(ram, seL4_ARM_SmallPageObject);
        map_shared(reply, &procs[SENTINEL].task, SENTINEL_REPLY + i * PAGE, seL4_AllRights);
        map_shared(reply, &procs[OPEN_RT].task, OPEN_SENTINEL_REPLY + i * PAGE, seL4_CanRead);
      }
    }
  }
  if (procs[NET].package && procs[OPEN_RT].package) {
    // Only the Open Runtime calls the network bridge, and the bridge calls
    // nobody. It runs while the Open Runtime waits for its answer: at its priority.
    prepare_process(NET);
    procs[NET].ep = create(ram, seL4_EndpointObject);
    grant(&procs[NET].task, 1, procs[NET].ep, 0, true);
    check(seL4_TCB_SetPriority(procs[NET].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
    if (procs[OPEN_RT].task.pd) {
      grant(&procs[OPEN_RT].task, OPEN_SLOT_NET, procs[NET].ep, OPEN_RUNTIME_BADGE, false);
      for (unsigned i = 0; i < NET_WINDOW_PAGES; i++) {
        unsigned frame = create(ram, seL4_ARM_SmallPageObject);
        map_shared(frame, &procs[NET].task, NET_WINDOW + i * PAGE, seL4_AllRights);
        map_shared(frame, &procs[OPEN_RT].task, OPEN_NET_WINDOW + i * PAGE, seL4_AllRights);
      }
    }
  }
  if (procs[BT].package && procs[OPEN_RT].package) {
    // Only the Open Runtime calls the Bluetooth service, and the service
    // calls only Display (the pairing prompt). It runs while the Open
    // Runtime waits for its answer: at its priority.
    prepare_process(BT);
    procs[BT].ep = create(ram, seL4_EndpointObject);
    grant(&procs[BT].task, 1, procs[BT].ep, 0, true);
    grant(&procs[BT].task, BT_SLOT_DISPLAY, procs[DISPLAY].ep, BT, false);
    check(seL4_TCB_SetPriority(procs[BT].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
    // Its own thread (slot BT_SLOT_TCB), allowed up to that priority: it
    // gathers its random seed's timer jitter at the services' priority (100),
    // where a yield lets USB Diagnostics and this supervisor run (and Storage
    // and Radio with fewer than four cores, service_core.h), never at 150,
    // where it would hold them all off core 0 (services/bluetooth/seed.rs).
    check(seL4_TCB_SetMCPriority(procs[BT].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
    check(seL4_CNode_Copy(procs[BT].task.caps, BT_SLOT_TCB, CAP_BITS, seL4_CapInitThreadCNode,
                          procs[BT].task.thread, SEL4_DEPTH, seL4_AllRights));
    if (procs[OPEN_RT].task.pd) {
      grant(&procs[OPEN_RT].task, OPEN_SLOT_BT, procs[BT].ep, OPEN_RUNTIME_BADGE, false);
      for (unsigned i = 0; i < BT_WINDOW_PAGES; i++) {
        unsigned frame = create(ram, seL4_ARM_SmallPageObject);
        map_shared(frame, &procs[BT].task, BT_WINDOW + i * PAGE, seL4_AllRights);
        map_shared(frame, &procs[OPEN_RT].task, OPEN_BT_WINDOW + i * PAGE, seL4_AllRights);
      }
    }
  }
  if (procs[STORAGE].task.pd) {
    unsigned frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(frame, &procs[STORAGE].task, STORAGE_READY, seL4_AllRights);
    map_shared(frame, &bootstrap, STORAGE_READY_VA, seL4_CanRead);
    storage_ready = (volatile const unsigned *)STORAGE_READY_VA;
  }
#if VM_AARCH64
  // The Bluetooth service's sealing key for its bond store, which travels
  // through the Open Runtime and the file bridge: Storage derives it from the
  // device root key once /data is open and writes it here (storage.rs
  // publish_bluetooth_key); the service only reads it. Never the Open
  // Runtime's. Storage has the page whether or not the service runs.
  if (procs[STORAGE].task.pd) {
    unsigned frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(frame, &procs[STORAGE].task, STORAGE_BT_KEY, seL4_AllRights);
    if (procs[BT].task.pd) map_shared(frame, &procs[BT].task, BT_SEAL_KEY, seL4_CanRead);
  }
#endif
  if (procs[FILES].package && procs[OPEN_RT].package) {
    // Only the Open Runtime calls the file bridge, and the bridge calls only
    // Runtime (Storage's lane). It runs while the Open Runtime waits for its
    // answer: at its priority.
    prepare_process(FILES);
    procs[FILES].ep = create(ram, seL4_EndpointObject);
    grant(&procs[FILES].task, 1, procs[FILES].ep, 0, true);
    grant(&procs[FILES].task, FILES_SLOT_RUNTIME, procs[RUNTIME].ep, FILES_RUNTIME_BADGE, false);
    check(seL4_TCB_SetPriority(procs[FILES].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
    // Its own thread (slot FILES_SLOT_TCB), allowed up to that priority: while
    // it waits for Storage's lane it steps below Storage and Runtime's lanes
    // (100), which run the request, and comes back up (services/files/process.rs).
    check(seL4_TCB_SetMCPriority(procs[FILES].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
    check(seL4_CNode_Copy(procs[FILES].task.caps, FILES_SLOT_TCB, CAP_BITS, seL4_CapInitThreadCNode,
                          procs[FILES].task.thread, SEL4_DEPTH, seL4_AllRights));
    if (procs[OPEN_RT].task.pd) {
      grant(&procs[OPEN_RT].task, OPEN_SLOT_FILES, procs[FILES].ep, OPEN_RUNTIME_BADGE, false);
      for (unsigned i = 0; i < FILES_WINDOW_PAGES; i++) {
        unsigned frame = create(ram, seL4_ARM_SmallPageObject);
        map_shared(frame, &procs[FILES].task, FILES_WINDOW + i * PAGE, seL4_AllRights);
        map_shared(frame, &procs[OPEN_RT].task, OPEN_FILES_WINDOW + i * PAGE, seL4_AllRights);
      }
    }
  }
  if (procs[GPU].package && procs[OPEN_RT].package) {
    prepare_process(GPU);
    procs[GPU].ep = create(ram, seL4_EndpointObject);
    grant(&procs[GPU].task, 1, procs[GPU].ep, 0, true);
    check(seL4_TCB_SetPriority(procs[GPU].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
#ifdef VIOLET_FOGONA
    seL4_CPtr gpu_note = create(ram, seL4_NotificationObject);
    seL4_CPtr gpu_badged = next_slot++, gpu_irq = next_slot++;
    check(seL4_CNode_Mint(seL4_CapInitThreadCNode, gpu_badged, SEL4_DEPTH,
                          seL4_CapInitThreadCNode, gpu_note, SEL4_DEPTH,
                          seL4_AllRights, GPU_IRQ_BADGE));
#ifdef CONFIG_ENABLE_SMP_SUPPORT
    unsigned gpu_core = service_core(SERVICE_CORE_RUNTIME, (unsigned)boot->numNodes);
    seL4_Error gpu_irq_err = seL4_IRQControl_GetTriggerCore(
        seL4_CapIRQControl, GPU_IRQ_GIC, 0,
        seL4_CapInitThreadCNode, gpu_irq, SEL4_DEPTH, gpu_core);
#else
    seL4_Error gpu_irq_err = seL4_IRQControl_GetTrigger(
        seL4_CapIRQControl, GPU_IRQ_GIC, 0,
        seL4_CapInitThreadCNode, gpu_irq, SEL4_DEPTH);
#endif
    if (!gpu_irq_err) {
      gpu_irq_handler = gpu_irq;
      if (!seL4_IRQHandler_SetNotification(gpu_irq, gpu_badged) &&
          !seL4_TCB_BindNotification(procs[GPU].task.thread, gpu_note)) {
        check(seL4_CNode_Copy(procs[GPU].task.caps, GPU_SLOT_IRQ, CAP_BITS,
                              seL4_CapInitThreadCNode, gpu_irq, SEL4_DEPTH, seL4_AllRights));
        check(seL4_CNode_Copy(procs[GPU].task.caps, GPU_SLOT_NOTE, CAP_BITS,
                              seL4_CapInitThreadCNode, gpu_note, SEL4_DEPTH, seL4_CanRead));
      }
    }
#endif
    if (procs[OPEN_RT].task.pd) {
      grant(&procs[OPEN_RT].task, OPEN_SLOT_GPU, procs[GPU].ep, OPEN_RUNTIME_BADGE, false);
      for (unsigned i = 0; i < GPU_OPEN_PAGES; i++) {
        unsigned frame = create(ram, seL4_ARM_SmallPageObject);
        map_shared(frame, &procs[GPU].task, GPU_OPEN_WINDOW + i * PAGE, seL4_AllRights);
        map_shared(frame, &procs[OPEN_RT].task, OPEN_GPU_WINDOW + i * PAGE, seL4_AllRights);
      }
    }
    if (procs[DISPLAY].task.pd) {
      grant(&procs[DISPLAY].task, DISPLAY_SLOT_GPU, procs[GPU].ep, DISPLAY, false);
    }
  }
  if (procs[AUDIO].package) {
    // Only Runtime calls Audio. On the handset Audio reaches the PMIC through Power.
    prepare_process(AUDIO);
    procs[AUDIO].ep = create(ram, seL4_EndpointObject);
    grant(&procs[AUDIO].task, 1, procs[AUDIO].ep, 0, true);
    grant(&procs[RUNTIME].task, RUNTIME_AUDIO_SLOT, procs[AUDIO].ep, RUNTIME, false);
    if (procs[POWER].package)
      grant(&procs[AUDIO].task, AUDIO_POWER_SLOT, procs[POWER].ep, AUDIO, false);
    // Raw PCM from open apps: a header page and a 16-page ring, at 0x09300000
    // in Audio and 0x09100000 in the Open Runtime, then an 8-page ring of
    // microphone samples for /dev/violet/mic.
    for (unsigned i = 0; i < 25; i++) {
      unsigned frame = create(ram, seL4_ARM_SmallPageObject);
      map_shared(frame, &procs[AUDIO].task, 0x09300000 + i * PAGE, seL4_AllRights);
      if (procs[OPEN_RT].task.pd)
        map_shared(frame, &procs[OPEN_RT].task, 0x09100000 + i * PAGE, seL4_AllRights);
    }
    // Audio's published state (services/audio/process.rs, Audio::snapshot):
    // Runtime reads it instead of calling Audio, which answers only between
    // hardware polls.
    unsigned state_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(state_frame, &procs[AUDIO].task, 0x09320000, seL4_AllRights);
    map_shared(state_frame, &procs[RUNTIME].task, 0x07500000, seL4_CanRead);
  }
  if (procs[CAMERA].package) {
    // Only the Open Runtime talks to Camera, through one shared page
    // (services/camera/process.rs): its requests and Camera's state. The
    // frames follow, once the board's frame memory is known (camera_frames).
    prepare_process(CAMERA);
    if (procs[POWER].package)
      grant(&procs[CAMERA].task, CAMERA_POWER_SLOT, procs[POWER].ep, CAMERA, false);
    unsigned state_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(state_frame, &procs[CAMERA].task, 0x09320000, seL4_AllRights);
    if (procs[OPEN_RT].task.pd)
      map_shared(state_frame, &procs[OPEN_RT].task, 0x09120000, seL4_AllRights);
  }
  if (procs[FINGERPRINT].package) {
    prepare_process(FINGERPRINT);
    unsigned cmd_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(cmd_frame, &procs[FINGERPRINT].task, FP_CMD_VA, seL4_AllRights);
    if (procs[OPEN_RT].task.pd)
      map_shared(cmd_frame, &procs[OPEN_RT].task, OPEN_FP_CMD_VA, seL4_AllRights);
    unsigned state_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(state_frame, &procs[FINGERPRINT].task, FP_STATE_VA, seL4_AllRights);
    if (procs[OPEN_RT].task.pd)
      map_shared(state_frame, &procs[OPEN_RT].task, OPEN_FP_STATE_VA, seL4_CanRead);
    if (procs[DISPLAY].task.pd)
      map_shared(state_frame, &procs[DISPLAY].task, DISPLAY_FP_STATE_VA, seL4_CanRead);
#ifdef VIOLET_FOGONA
    fogona_fp_attach(state_frame, cmd_frame);
#endif
    if (procs[STORAGE].task.pd) {
      grant(&procs[FINGERPRINT].task, FP_SLOT_STORAGE, procs[STORAGE].ep, FINGERPRINT, false);
      for (unsigned i = 0; i < 16; i++) {
        unsigned win = create(ram, seL4_ARM_SmallPageObject);
        map_shared(win, &procs[STORAGE].task, STORAGE_FP_WINDOW + i * PAGE, seL4_AllRights);
        map_shared(win, &procs[FINGERPRINT].task, FP_STORAGE_VA + i * PAGE, seL4_AllRights);
      }
    }
  }
  // Display is the compositor and the trusted UI (system/compositor): it
  // samples Touch itself (it routes every touch before the Open Runtime sees
  // one), checks the passcode with Storage's key block through a page only
  // the two share (Storage at 0x0d320000, Display at 0x09810000), and cleans
  // its cached scanout (its own VSpace, on AArch32). It runs when called, on
  // its own timer and on Touch's signal (the notification bound to its thread,
  // display_note), at the Open Runtime's priority, so a present or a touch is
  // not held behind the services that poll at 100.
  if (procs[DISPLAY].task.pd) {
    struct task *d = &procs[DISPLAY].task;
    grant(d, DISPLAY_SLOT_TOUCH, procs[TOUCH].ep, DISPLAY, false);
    check(seL4_CNode_Copy(d->caps, DISPLAY_SLOT_VSPACE, CAP_BITS, seL4_CapInitThreadCNode, d->pd, SEL4_DEPTH,
                          seL4_AllRights));
    if (procs[STORAGE].package) {
      grant(d, DISPLAY_SLOT_STORAGE, procs[STORAGE].ep, DISPLAY, false);
      unsigned window = create(ram, seL4_ARM_SmallPageObject);
      map_shared(window, &procs[STORAGE].task, 0x0d320000, seL4_AllRights);
      map_shared(window, d, 0x09810000, seL4_AllRights);
    }
    check(seL4_TCB_SetPriority(d->thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
    seL4_CPtr note = create(ram, seL4_NotificationObject);
    if (!seL4_TCB_BindNotification(d->thread, note)) display_note = note;
#ifndef VIOLET_MOTO
    // QEMU's Touch has no interrupt and only answers Display's samples: at
    // the same priority, a sample is not held behind the polling services.
    // (The handset's raises itself once its firmware is loaded.)
    check(seL4_TCB_SetPriority(procs[TOUCH].task.thread, seL4_CapInitThreadTCB, OPEN_EVENT_PRIORITY));
#endif
  }
  for (unsigned id = 1; id < COUNT; id++)
    if ((id == LAUNCHER || id == WATCH || id >= WIFI) && procs[id].package)
      grant(&procs[id].task, 1, procs[RUNTIME].ep, id, false);
  grant(&procs[PACKAGES].task, 7, life, PACKAGES, false);
  grant(&procs[RUNTIME].task, 7, life, RUNTIME, false);
#ifdef VIOLET_QEMU
#ifdef VIOLET_FOGONA
  fogona_map_devices();
  fg_mdss_frame_irq();
#else
  for (unsigned i = 0; i < sizeof(devices) / sizeof(*devices); i++) {
    struct device_page d = devices[i];
    struct task *t = &procs[d.id].task;
    // The socket pages are the network bridge's when it runs (the rows say
    // OPEN_RT, the 32-bit system's owner); the Bluetooth pages stay.
    if (d.id == OPEN_RT && net_page(d.va)) t = net_task(t);
    // The HCI pages are the Bluetooth service's (AArch64): never the Open Runtime's there.
    if (d.id == OPEN_RT && bt_page(d.va)) t = bt_task(t);
    if (!t || !t->pd)
      continue;
    // The root key blob (crypt cluster), the doorbell parameter page (0x49005000),
    // and host-to-guest VSHM rings are read-only to their guest processes so a bug
    // cannot overwrite them.
    bool ro = d.pa == 0x49003000 || d.pa == 0x49005000 || d.pa == 0x49120000 ||
              d.pa == 0x49121000 || d.pa == 0x49124000 ||
              (d.pa >= 0x49140000 && d.pa <= 0x49180000) ||
              d.pa == 0x491a0000;
    seL4_CapRights_t rights = ro ? seL4_CanRead : seL4_AllRights;
#if VM_AARCH64
    seL4_ARM_VMAttributes attrs = seL4_ARM_ExecuteNever;
    if (d.pa >= 0x40000000) attrs |= seL4_ARM_PageCacheable;
    for (unsigned k = 0; k < d.pieces; k++) {
      check(seL4_ARM_Page_Unmap(d.frame + k));
      check(seL4_ARM_Page_Map(d.frame + k, t->pd, d.va + ((seL4_Word)k << d.piece_bits), rights, attrs));
    }
#else
    check(seL4_ARM_Page_Unmap(d.frame));
    ensure_table(t, d.va);
    check(seL4_ARM_Page_Map(d.frame, t->pd, d.va, rights,
                            seL4_ARM_ExecuteNever));
#endif
  }
  // The Sentinel derives its sealing key from the device root key
  // (system/sentinel/seal.rs `master`): the same blob page, read-only, with
  // Storage's attributes. Never the Open Runtime's.
  for (unsigned i = 0; i < sizeof(devices) / sizeof(*devices); i++)
    if (devices[i].pa == 0x49003000 && procs[SENTINEL].task.pd) {
      unsigned copy = next_slot++;
      check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH, seL4_CapInitThreadCNode,
                            devices[i].frame, SEL4_DEPTH, seL4_CanRead));
      ensure_table(&procs[SENTINEL].task, SENTINEL_ROOT_KEY);
      check(seL4_ARM_Page_Map(copy, procs[SENTINEL].task.pd, SENTINEL_ROOT_KEY, seL4_CanRead,
#if VM_AARCH64
                              seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever));
#else
                              seL4_ARM_ExecuteNever));
#endif
    }
#endif
#else
  boot_stage(1);
  // Cacheable, as the supervisor maps the same frames while it composes the
  // catalog there. Storage once read them uncached: it saw RAM the
  // supervisor's dirty cache lines had not reached yet, and lines written
  // back while it worked changed the data under it, so the bank's checksum
  // (taken at the end) did not match the sectors written before, and the
  // loader refused the installed catalog at the next boot.
  for (unsigned i = 0; i < 2; i++) {
#if VM_AARCH64
    map_section(catalog_candidate_frame[i], &procs[STORAGE].task, 0x0d100000 + i * 0x100000, seL4_CanRead,
                seL4_ARM_Default_VMAttributes | seL4_ARM_ExecuteNever, true);
#else
    unsigned copy_catalog=next_slot++;
    check(seL4_CNode_Copy(seL4_CapInitThreadCNode,copy_catalog,SEL4_DEPTH,seL4_CapInitThreadCNode,
                          catalog_candidate_frame[i],SEL4_DEPTH,seL4_CanRead));
    check(seL4_ARM_Page_Map(copy_catalog,procs[STORAGE].task.pd,0x0d100000 + i * 0x100000,seL4_CanRead,
                            seL4_ARM_Default_VMAttributes | seL4_ARM_ExecuteNever));
#endif
  }
  if (usb_factory_only) procs[USB_DIAG].package = factory_usb;
  if (usb_trial_bytes) {
    // The scratch section survives group teardown. The inbox does not.
    memcpy((void *)inbox, usb_scratch, usb_trial_bytes);
    uploaded = upload_size = usb_trial_bytes;
    if (inbox->id == USB_DIAG && valid_inbox()) {
      procs[USB_DIAG].package = inbox;
      usb_trial_generation = generation;
      usb_deadline = ticks64() + (unsigned long long)ticks_per_ms * usb_trial_timeout_ms;
    } else {
      usb_trial_bytes = 0;
    }
  }
  prepare_process(USB_DIAG);
  grant(&procs[USB_DIAG].task,7,life,USB_TRANSFER_BADGE,false);
  grant(&procs[USB_DIAG].task,6,procs[POWER].ep,USB_DIAG,false);
  if (procs[AUDIO].package) {
    // Audio publishes diagnostics to USB; USB passes developer requests back.
    unsigned status_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(status_frame, &procs[AUDIO].task, 0x09203000, seL4_AllRights);
    map_shared(status_frame, &procs[USB_DIAG].task, 0x09203000, seL4_CanRead);
    unsigned request_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(request_frame, &procs[USB_DIAG].task, 0x09204000, seL4_AllRights);
    map_shared(request_frame, &procs[AUDIO].task, 0x09204000, seL4_CanRead);
    grant(&procs[AUDIO].task, 7, life, AUDIO_LIFE_BADGE, false);
  }
  if (procs[CAMERA].package) {
    // Camera's diagnostics and developer requests, as for Audio.
    unsigned status_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(status_frame, &procs[CAMERA].task, 0x09203000, seL4_AllRights);
    map_shared(status_frame, &procs[USB_DIAG].task, 0x09207000, seL4_CanRead);
    unsigned request_frame = create(ram, seL4_ARM_SmallPageObject);
    map_shared(request_frame, &procs[USB_DIAG].task, 0x09208000, seL4_AllRights);
    map_shared(request_frame, &procs[CAMERA].task, 0x09204000, seL4_CanRead);
    // A 64 KiB preview Camera writes for `moto-package camera-shot`.
    for (unsigned i = 0; i < 16; i++) {
      unsigned frame = create(ram, seL4_ARM_SmallPageObject);
      map_shared(frame, &procs[CAMERA].task, 0x09340000 + i * PAGE, seL4_AllRights);
      map_shared(frame, &procs[USB_DIAG].task, 0x09230000 + i * PAGE, seL4_CanRead);
    }
    grant(&procs[CAMERA].task, 7, life, CAMERA_LIFE_BADGE, false);
  } else {
    // No Camera in this image: USB Diagnostics still reads these addresses
    // for camera-status and camera-shot, and a fault there suspends it for
    // the boot. Blank pages answer zeros and take requests nobody reads.
    unsigned blank = create(ram, seL4_ARM_SmallPageObject);
    map_shared(blank, &procs[USB_DIAG].task, 0x09207000, seL4_CanRead);
    for (unsigned i = 0; i < 16; i++) map_shared(blank, &procs[USB_DIAG].task, 0x09230000 + i * PAGE, seL4_CanRead);
    map_shared(create(ram, seL4_ARM_SmallPageObject), &procs[USB_DIAG].task, 0x09208000, seL4_AllRights);
  }
  unsigned diagnostic_frame = create(ram, seL4_ARM_SmallPageObject);
  map_lane(diagnostic_frame, &bootstrap, 0x09202000);
  map_shared(diagnostic_frame, &procs[USB_DIAG].task, 0x09202000, seL4_CanRead);
  for (unsigned id = RADIO; id <= POWER; id++) {
    unsigned frame = create(ram, seL4_ARM_SmallPageObject);
    unsigned va = 0x09200000 + (id - RADIO) * PAGE;
    map_shared(frame, &procs[id].task, va, seL4_AllRights);
    map_shared(frame, &procs[USB_DIAG].task, va, seL4_CanRead);
    // The load meter writes its counters at the end of Power's (loadmeter.h).
    if (id == POWER) lm_power_page = frame;
  }
  board_device(TOUCH, 0x10000000, 0x09000000, 0x09708000); // topckgen: audio clock muxes
  board_device(TOUCH, 0x10001000, 0x09001000, 0x09701000);
  device(TOUCH, 0x10002000, 0x09004000, 12);
  board_device(TOUCH, 0x10005000, 0x09002000, 0x09702000);
  device(0, 0x10006000, 0x09700000, 12);
  unsigned spm_frame = LAST_FRAME;
  ensure_table(&procs[RADIO].task, 0x09000000);
  unsigned spm_copy = next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode, spm_copy, SEL4_DEPTH, seL4_CapInitThreadCNode,
                        spm_frame, SEL4_DEPTH, seL4_CanRead));
  check(seL4_ARM_Page_Map(spm_copy, procs[RADIO].task.pd, 0x09000000,
                          seL4_CanRead, seL4_ARM_ExecuteNever));
  // Power reads the SPM's power status (which CPU clusters are up).
  ensure_table(&procs[POWER].task, 0x09004000);
  unsigned spm_power = next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode, spm_power, SEL4_DEPTH, seL4_CapInitThreadCNode,
                        spm_frame, SEL4_DEPTH, seL4_CanRead));
  check(seL4_ARM_Page_Map(spm_power, procs[POWER].task.pd, 0x09004000,
                          seL4_CanRead, seL4_ARM_ExecuteNever));
  grant(&procs[RADIO].task, 7, life, RADIO, false);
  // Radio's own thread, allowed up to 160, for its WMT handshake (transport.c, hold_cpu).
  check(seL4_TCB_SetMCPriority(procs[RADIO].task.thread, seL4_CapInitThreadTCB, 160));
  check(seL4_CNode_Copy(procs[RADIO].task.caps, 12, CAP_BITS, seL4_CapInitThreadCNode,
                        procs[RADIO].task.thread, SEL4_DEPTH, seL4_AllRights));
  // Power runs above the Open Runtime, Touch (150) and apps (120), below
  // Radio's held CPU (160): its frequency governor must get to run while
  // they keep the CPU busy, or the clock could not rise when it is needed.
  // Its own thread, allowed up to 200, so a CPU clock change (the domain on
  // the crystal for about 25 us) is not preempted midway
  // (targets/moto-g-pure/power.rs, transport.c set_own_priority).
  check(seL4_TCB_SetMCPriority(procs[POWER].task.thread, seL4_CapInitThreadTCB, 200));
  check(seL4_TCB_SetPriority(procs[POWER].task.thread, seL4_CapInitThreadTCB, 155));
  check(seL4_CNode_Copy(procs[POWER].task.caps, 12, CAP_BITS, seL4_CapInitThreadCNode,
                        procs[POWER].task.thread, SEL4_DEPTH, seL4_AllRights));
  board_device(TOUCH, 0x10007000, 0x09005000, 0x09703000);
#if VM_AARCH64
  // Power asks the supervisor for suspend to RAM (suspend.h) on the life endpoint.
  grant(&procs[POWER].task, 7, life, POWER, false);
#endif
  // EINT: the touch controller's interrupt line (Touch's), and the PMIC's
  // (EINT 144), which the supervisor unmasks while asleep so the power key
  // wakes the SoC (suspend.h).
  board_device(TOUCH, 0x1000b000, 0x09006000, 0x09713000);
  // APMIXED: the MIPI receivers' 26 MHz gates (the supervisor's) and the CPU
  // PLLs (Power's, services/power/README.md).
  board_device(POWER, 0x1000c000, 0x09001000, 0x0970d000);
  device(POWER, 0x1000d000, 0x09000000, 12);
  if (procs[AUDIO].package) {
    // Keypad (Volume Down), read-only: Audio cannot reconfigure the scan.
    mapping = &procs[AUDIO].task;
    map_device_rights(0x10010000, 0x09000000, 12, seL4_CanRead);
  }
  // MCUCFG: the CPU clusters' clock dividers and muxes, for Power's frequency
  // scaling. (Device windows are made in ascending physical order, memory.h.)
  device(POWER, 0x10200000, 0x09002000, 12);
  root_device(0x10200000, 0x0970c000); // and the interrupt polarity (sysirq, +0xa80) for display_engine
  if (procs[DISPLAY].task.pd) {
    // The M4U, the IOMMU between the display engine's memory port (SMI larb0)
    // and memory (m4u.rs): read-only for Display, which reports it
    // (moto-package display-status); the supervisor's to program, at 0x09709000.
    mapping = &procs[DISPLAY].task;
    map_device_rights(0x10205000, 0x09822000, 12, seL4_CanRead);
    root_device(0x10205000, 0x09709000);
  }
#if VM_AARCH64
  // Channel A's DDR PHY and DRAM controller, the supervisor's, read only: the
  // DRAM's data rate, which picks the SPM's firmware (suspend.h suspend_dram).
  device_rights(0, 0x10228000, 0x09716000, 12, seL4_CanRead);
  device_rights(0, 0x10229000, 0x09717000, 12, seL4_CanRead);
  device_rights(0, 0x1022a000, 0x09718000, 12, seL4_CanRead);
#endif
  // The SSPM's mailbox 1 (its shared words and its control), the
  // supervisor's alone: it tells the SSPM of a suspend to RAM and the resume
  // with two fixed commands, as the factory kernel does (suspend.h).
  device(0, 0x10460000, 0x09714000, 12);
  device(0, 0x10461000, 0x09715000, 12);
#if VM_AARCH64
  // The SSPM's mailbox 3, its MCDI's (the CPUs' power controller): the
  // available-CPU and isolation masks Linux's MCDI driver writes there
  // (suspend.h suspend_mcdi).
  device(0, 0x10480000, 0x09719000, 12);
  // MCDI's SRAM (the factory tree's mcdi@110100), which Linux's MCDI driver
  // zeroes at its start (suspend.h, `spm-park sram`).
  device(0, 0x00110000, 0x0971a000, 12);
#endif
  if (procs[AUDIO].package) {
    mapping = &procs[AUDIO].task;
    map_device(0x11007000, 0x09004000, 12); // I2C0: FS1603 speaker amplifier
  }
  if (procs[CAMERA].package)
    device(CAMERA, 0x11009000, 0x09002000, 12); // I2C2: the rear camera's control bus
  device(RADIO, 0x1100c000, 0x09010000, 12);
  device(TOUCH, 0x11013000, 0x09003000, 12);
#if VM_AARCH64
  // I2C5: the external bq25601 charger, which Power keeps charging
  // (targets/moto-g-pure/charger.rs). Device frames come out of their
  // untyped in address order, so it sits between Touch's and USB's.
  device(POWER, 0x11016000, 0x09005000, 12);
#endif
  device(USB_DIAG, 0x11200000, 0x09000000, 12);
  if (procs[AUDIO].package) {
    // AFE registers, then its 36 KiB SRAM (the playback buffer).
    mapping = &procs[AUDIO].task;
    for (unsigned off = 0; off < 0xa000; off += PAGE)
      map_device(0x11220000 + off, 0x09010000 + off, 12);
  }
  board_device(STORAGE, 0x11230000, 0x0a000000, 0x0a000000);
  record_boot_stage(4);
  if (procs[CAMERA].package) {
    // The MIPI CSI receivers' analog front ends (CSI0A/B, CSI1A/B, CSI2A/B).
    mapping = &procs[CAMERA].task;
    for (unsigned off = 0; off < 0x6000; off += PAGE)
      map_device(0x11c10000 + off, 0x09020000 + off, 12);
  }
  // The eFuse controller, read-only: Power shows a few of its words (`power
  // hw 2`) and never programs a fuse (the speed bin comes from LK's devinfo
  // copy, which the loader leaves).
  mapping = &procs[POWER].task;
  map_device_rights(0x11c50000, 0x09003000, 12, seL4_CanRead);
  device(USB_DIAG, 0x11cc0000, 0x09001000, 12);
  if (procs[CAMERA].package) {
    // MMSYS config (the camera's bridge to the MM bus is one of its clock
    // gates) and SMI common (the camera power domain's bus clamp).
    device(0, 0x14000000, 0x0970f000, 12);
    device(0, 0x14002000, 0x0970e000, 12);
  }
  if (procs[DISPLAY].task.pd) {
    // The display engine for Display (system/compositor/planes.rs): SMI larb0,
    // its port to memory, read-only, and DISP_OVL0. DISP_OVL0 is writable on
    // the AArch64 handset only once the M4U confines what the engine reads
    // (display_iommu returned M4U_CONFINED; Display then gives the Open
    // Runtime's surfaces a hardware layer), and read-only otherwise and with
    // VIOLET_DISPLAY_OVERLAY=0 (Display copies). The supervisor keeps its own
    // writable view of DISP_OVL0 to turn the layers off before a rebuild
    // (display_engine_release). Here, between SMI common and DISP_RDMA0:
    // device frames come from their untyped in ascending order.
    mapping = &procs[DISPLAY].task;
    map_device_rights(0x14003000, 0x09821000, 12, seL4_CanRead);
    root_device(0x14003000, 0x0970b000); // larb0's ports, the supervisor's to switch to the M4U
    // Display reports them and its frame budget in a page USB Diagnostics
    // reads (moto-package display-status); the supervisor's record of the
    // M4U is on a page of its own that both map read-only (m4u_state).
    unsigned display_status = create(ram, seL4_ARM_SmallPageObject), m4u_page = create(ram, seL4_ARM_SmallPageObject);
    map_shared(display_status, &procs[DISPLAY].task, 0x09811000, seL4_AllRights);
    map_shared(display_status, &procs[USB_DIAG].task, 0x09209000, seL4_CanRead);
    map_shared(display_status, &bootstrap, 0x09710000, seL4_AllRights);
    map_shared(m4u_page, &procs[DISPLAY].task, 0x09812000, seL4_CanRead);
    map_shared(m4u_page, &procs[USB_DIAG].task, 0x0920a000, seL4_CanRead);
    map_shared(m4u_page, &bootstrap, M4U_PAGE_VA, seL4_AllRights);
    display_engine((volatile unsigned *)0x09710000);
    bool confined = false;
#if VM_AARCH64 && defined(VIOLET_DISPLAY_OVERLAY)
    confined = display_iommu() == M4U_CONFINED;
    m4u_publish();
#endif
    mapping = &procs[DISPLAY].task;
    if (confined)
      map_device_rights(0x1400b000, 0x09820000, 12, seL4_AllRights);
    else
      map_device_rights(0x1400b000, 0x09820000, 12, seL4_CanRead);
    root_device(0x1400b000, 0x09712000); // OVL_ROOT_VA, for display_engine_release
#if VM_AARCH64 && defined(VIOLET_DISPLAY_OVERLAY)
    ovl_root_mapped = true;
    if (confined) display_frame_irq();
#endif
  } else {
    // No Display: USB Diagnostics still reads the pages (display-status).
    map_shared(create(ram, seL4_ARM_SmallPageObject), &procs[USB_DIAG].task, 0x09209000, seL4_CanRead);
    map_shared(create(ram, seL4_ARM_SmallPageObject), &procs[USB_DIAG].task, 0x0920a000, seL4_CanRead);
  }
  if (procs[OPEN_RT].package) {
    // DISP_RDMA0, read-only: the Open Runtime reads the panel's scan line
    // there to present without tearing (docs/8ms-frame-pipeline-rfc.md).
    mapping = &procs[OPEN_RT].task;
    map_device_rights(0x1400d000, 0x09804000, 12, seL4_CanRead);
  }
  if (procs[DISPLAY].task.pd) {
    // DSI0 (0x14014000, strictly after DISP_RDMA0 0x1400d000 in physical order):
    // panel backlight control via video-mode DCS 0x51 (WRDISBV).
    mapping = &procs[DISPLAY].task;
    map_device_rights(0x14014000, 0x09823000, 12, seL4_AllRights);
  }
  board_device(RADIO, 0x18002000, 0x09015000, 0x09706000); // connectivity MCU and ROM mailbox
  device(RADIO, 0x18004000, 0x09011000, 12);
  device(RADIO,0x18006000,0x09014000,12); // WLAN DMA packet scheduler
  board_device(RADIO,0x18007000,0x09012000,0x09704000); // always-on connectivity clock check
  mapping = &bootstrap;
  map_device_rights(0x180b1000, 0x09705000, 12, seL4_CanRead);
  board_device(RADIO,0x180c1000,0x09013000,0x09707000); // shared oscillator control
  if (procs[CAMERA].package) {
    // The camera subsystem, powered on request (camera_platform): its clock
    // gates, SMI larb3 (the camera's memory port), the four sensor interfaces
    // with their muxes and test pattern generators, and CAMSV1, which writes
    // what a sensor interface receives straight to memory.
    mapping = &procs[CAMERA].task;
    map_device(0x1a000000, 0x09000000, 12);
    map_device(0x1a002000, 0x09001000, 12);
    for (unsigned off = 0; off < 0x8000; off += PAGE)
      map_device(0x1a040000 + off, 0x09010000 + off, 12);
    map_device(0x1a050000, 0x09018000, 12);
  }
  mapping = &procs[RADIO].task;
  for (unsigned off = 0; off < 0x300000; off += 0x100000)
    map_device(0x42400000 + off, 0x09c00000 + off, 20);
  for (unsigned off = 0; off < 0x400000; off += 0x100000)
    map_device(0x42000000 + off, 0x09800000 + off, 20);
  for (unsigned off = 0; off < 0x200000; off += 0x100000)
    map_device_rights(0x43e00000 + off, 0x09400000 + off, 20, seL4_CanRead);
#if VM_AARCH64
  // The page before the handoff page: the watch words (watch_map).
  watch_frame = WINDOW_COUNT >= 2 ? WINDOW_FIRST + WINDOW_COUNT - 2 : 0;
#endif
  // The loader's handoff words sit in the last page of 0x43f00000-0x44000000,
  // read at 0x09ffffxx: the whole section on AArch32, its last page (the
  // last frame made) on AArch64, at the same address.
  enum { HANDOFF_VA = VM_AARCH64 ? 0x09fff000 : 0x09f00000 };
  unsigned handoff_frame=LAST_FRAME, policy_cap=next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode,policy_cap,SEL4_DEPTH,seL4_CapInitThreadCNode,
                        handoff_frame,SEL4_DEPTH,seL4_CanRead));
  check(seL4_ARM_Page_Map(policy_cap,bootstrap.pd,HANDOFF_VA,seL4_CanRead,seL4_ARM_ExecuteNever));
  // Touch reads the loader's panel word at 0x43fffff0 to pick its firmware.
  unsigned touch_boot=next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode,touch_boot,SEL4_DEPTH,seL4_CapInitThreadCNode,
                        policy_cap,SEL4_DEPTH,seL4_CanRead));
  check(seL4_ARM_Page_Map(touch_boot,procs[TOUCH].task.pd,HANDOFF_VA,seL4_CanRead,seL4_ARM_ExecuteNever));
  // Power reads the chip's speed bin there (the loader's devinfo words).
  unsigned power_boot=next_slot++;
  check(seL4_CNode_Copy(seL4_CapInitThreadCNode,power_boot,SEL4_DEPTH,seL4_CapInitThreadCNode,
                        policy_cap,SEL4_DEPTH,seL4_CanRead));
  // A 4 KiB frame needs Power's page table on AArch64; AArch32 maps the section.
  if (VM_AARCH64) ensure_table(&procs[POWER].task, HANDOFF_VA);
  check(seL4_ARM_Page_Map(power_boot,procs[POWER].task.pd,HANDOFF_VA,seL4_CanRead,seL4_ARM_ExecuteNever));
#endif
  workers();
#ifdef VIOLET_MOTO
  boot_stage(2);
#endif
  surface(LAUNCHER);
  surface(WATCH);
  for (unsigned id = WIFI; id < COUNT; id++)
    if (procs[id].package)
      surface(id);
  timekeeper_start();
  open_runtime();
  camera_frames();
#if defined(VIOLET_MOTO) && VM_AARCH64
  storage_dma();
  // The pool's pieces above Camera's frames (0xe0800000-0xff800000), only
  // with the rest of the pool (the open apps' window was free).
  if (procs[PROCMGR].task.pd && moto_pool_cap[MOTO_POOL_PIECES - 1]) {
    unsigned pool_free = moto_pool_free();
    moto_pool_make(0xe0400000, 0xffffffff, pool_free);
    for (unsigned i = 0; i < MOTO_POOL_PIECES; i++)
      if (moto_pool_cap[i] && moto_pool[i].pa >= 0xe0400000) give_pm(PM_SLOT_POOL + i, moto_pool_cap[i]);
  }
#endif
  unsigned first = 0;
  // Scanout is Display's alone (system/compositor/README.md), mapped cached:
  // it copies the clients' rows there and cleans them to memory itself.
#ifdef VIOLET_MOTO
  struct task *display = &procs[DISPLAY].task;
  ensure_table(display, 0x08000000);
  for (unsigned k = 0; k < 65536 / VM_64K_STEP; k++) {
    unsigned copy = next_slot++;
    check(seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH, seL4_CapInitThreadCNode,
                          boot_display_frame + k, SEL4_DEPTH, seL4_AllRights));
    check(seL4_ARM_Page_Map(copy, display->pd, 0x08000000 + k * VM_64K_STEP, seL4_AllRights,
                            seL4_ARM_PageCacheable | seL4_ARM_ExecuteNever));
  }
  first = 65536;
#endif
#ifdef VIOLET_FOGONA
  fogona_display_map();
#else
  device_attrs = seL4_ARM_PageCacheable;
  for (unsigned off = first; off < 720 * 1600 * 4; off += 65536)
    device(DISPLAY, 0x79450000 + off, 0x08000000 + off, 16);
  device_attrs = 0;
#endif
  timekeeper_attach_all();
#ifdef VIOLET_MOTO
  loadmeter_start();
#endif
}
static void dismantle(void) {
#ifdef VIOLET_FOGONA
  fogona_usb_stop();
#endif
  timekeeper_stop();
#if defined(VIOLET_MOTO) && VM_AARCH64
  watch_root = 0; // its page goes with the revoke below
  watch_mask = 0;
  watch_frame = 0;
#endif
  storage_ready = 0; // its page goes with the revoke below
#ifdef VIOLET_MOTO
  touch_heartbeat = 0; // its page goes with the revoke below
  loadmeter_stop();
#endif
  display_note = 0;
#if VM_AARCH64
  pm_status_view = false; // its page goes with the revoke below
#endif
  for (unsigned i = 1; i < TOTAL; i++)
    if (procs[i].task.thread)
      check(seL4_TCB_Suspend(procs[i].task.thread));
#if defined(VIOLET_MOTO) && VM_AARCH64 && defined(VIOLET_DISPLAY_OVERLAY)
  display_engine_release();
#endif
#ifdef VIOLET_FOGONA
  fg_mdss_release();
  fg_touch_release();
#endif
  for (unsigned i = boot->untyped.start; i < boot->untyped.end; i++)
    check(seL4_CNode_Revoke(seL4_CapInitThreadCNode, i, SEL4_DEPTH));
  // The last handler capability: the interrupt is free for the next build.
  if (open_timer_handler) {
    seL4_CNode_Delete(seL4_CapInitThreadCNode, open_timer_handler, SEL4_DEPTH);
    open_timer_handler = 0;
  }
  if (touch_irq_handler) {
    seL4_CNode_Delete(seL4_CapInitThreadCNode, touch_irq_handler, SEL4_DEPTH);
    touch_irq_handler = 0;
  }
  if (gpu_irq_handler) {
    seL4_CNode_Delete(seL4_CapInitThreadCNode, gpu_irq_handler, SEL4_DEPTH);
    gpu_irq_handler = 0;
  }
#if defined(VIOLET_MOTO) && VM_AARCH64 && defined(VIOLET_DISPLAY_OVERLAY)
  if (ovl_irq_handler) {
    seL4_CNode_Delete(seL4_CapInitThreadCNode, ovl_irq_handler, SEL4_DEPTH);
    ovl_irq_handler = 0;
  }
#endif
#ifdef VIOLET_FOGONA
  if (fg_mdss_irq_handler) {
    seL4_CNode_Delete(seL4_CapInitThreadCNode, fg_mdss_irq_handler, SEL4_DEPTH);
    fg_mdss_irq_handler = 0;
  }
#endif
}
unsigned ticks_per_ms;
static unsigned long long ticks64(void) { return vm_counter(); }
unsigned ticks(void) { return (unsigned)ticks64(); }
// Fault containment for the Open Runtime (runtime/open/contain.rs). A fault
// in it (a panic, a bad pointer) starts its thread again at the package
// entry on a fresh stack, with its memory as the fault left it: the runtime
// sees it has run before, closes the app it was serving and carries on for
// the rest. Only a real fault message does this, never a stall, and only as
// often as open_recover.h allows; otherwise the thread is suspended as before.
#include "open_recover.h"
static struct open_warm open_warm;
static bool open_faulted;
static bool open_warm_restart(void) {
  if (!open_faulted ||
      !open_warm_allowed(&open_warm, ticks64(), (unsigned long long)OPEN_WARM_QUIET_MS * ticks_per_ms))
    return false;
  seL4_UserContext regs = {.pc = BASE, .sp = OPEN_STACK_TOP, .VM_ARG0 = OPEN_RT};
  return !seL4_TCB_WriteRegisters(procs[OPEN_RT].task.thread, 1, 0, sizeof(regs) / sizeof(seL4_Word), &regs);
}
// A sleep (suspend.h, the handset) does not count as time a lane was busy.
#if defined(VIOLET_MOTO) && VM_AARCH64
static unsigned suspend_since(unsigned since, unsigned long long now);
#define SUSPEND_SINCE(t) suspend_since(t, now64)
#else
#define SUSPEND_SINCE(t) (t)
#endif
// Fault containment for the network bridge (services/net/process.rs): a
// fault in it starts its thread again at the package entry on a fresh stack,
// as for the Open Runtime and under the same limits (open_recover.h). The
// bridge then answers the request it was serving with EIO (the Open Runtime
// is waiting in that call), starts its heap and resolver afresh and keeps
// its slot table, so open sockets go on. Past the limits a bridge fault is
// handled as any component's: the system is wired again.
static struct open_warm net_warm;
static bool net_warm_restart(void) {
  if (!procs[NET].task.thread ||
      !open_warm_allowed(&net_warm, ticks64(), (unsigned long long)OPEN_WARM_QUIET_MS * ticks_per_ms))
    return false;
  seL4_UserContext regs = {.pc = BASE, .sp = stack_top(NET), .VM_ARG0 = NET};
  return !seL4_TCB_WriteRegisters(procs[NET].task.thread, 1, 0, sizeof(regs) / sizeof(seL4_Word), &regs);
}
// The same for the Bluetooth service (services/bluetooth/process.rs): it
// answers the request it was serving with EIO, starts its heap (the host,
// the multiplexer) afresh, resets the controller before anything else is
// sent and asks the Open Runtime for the bond store again. Open Bluetooth
// devices end (the Open Runtime's handles for them read end of file).
static struct open_warm bt_warm;
static bool bt_warm_restart(void) {
  if (!procs[BT].task.thread ||
      !open_warm_allowed(&bt_warm, ticks64(), (unsigned long long)OPEN_WARM_QUIET_MS * ticks_per_ms))
    return false;
  seL4_UserContext regs = {.pc = BASE, .sp = stack_top(BT), .VM_ARG0 = BT};
  return !seL4_TCB_WriteRegisters(procs[BT].task.thread, 1, 0, sizeof(regs) / sizeof(seL4_Word), &regs);
}
// Fault containment for the file bridge (services/files/process.rs), the
// same way and under the same limits: the bridge answers the request it was
// serving with EIO, starts its heap afresh with /data unloaded, and the Open
// Runtime reads /data into it again (runtime/open/datalink.rs). What was
// not written back when it faulted is lost; what fsync said was stored is not.
static struct open_warm files_warm;
static bool files_warm_restart(void) {
  if (!procs[FILES].task.thread ||
      !open_warm_allowed(&files_warm, ticks64(), (unsigned long long)OPEN_WARM_QUIET_MS * ticks_per_ms))
    return false;
  seL4_UserContext regs = {.pc = BASE, .sp = stack_top(FILES), .VM_ARG0 = FILES};
  return !seL4_TCB_WriteRegisters(procs[FILES].task.thread, 1, 0, sizeof(regs) / sizeof(seL4_Word), &regs);
}
static unsigned stalled(unsigned timeout) {
  unsigned long long now64 = ticks64();
  unsigned now = (unsigned)now64;
  (void)now64;
  for (unsigned lane = TOUCH; lane <= PACKAGES; lane++) {
    if (!procs[lane].package)
      continue;
    // A Storage that has not started serving (storage_serving: on a first
    // boot after --take-userdata it copies the installed apps for about two
    // minutes first) is not stalled: Runtime's call to it waits, and a
    // restart would only start that copy again from its first sector.
    if (lane == STORAGE && !storage_serving())
      continue;
    volatile unsigned *box = (void *)(uintptr_t)(LANE_BASE + (lane - TOUCH) * PAGE);
    unsigned since = SUSPEND_SINCE(box[1020]);
    unsigned deadline=timeout;
#if defined(VIOLET_MOTO) || defined(FOGONA_WLAN_LOADER)
    // Firmware start, scan, WPA2 and DHCP run on one worker with individual deadlines.
    if (lane==RADIO) deadline=ticks_per_ms*60000u;
#endif
    if (since && (int)(now - since) > (int)deadline)
      return lane;
  }
  volatile unsigned *health = (void *)LANE_BASE;
  if ((int)(now - SUSPEND_SINCE(health[1021])) > (int)timeout)
    return RUNTIME;
  unsigned focus = health[1022];
  // Runtime's client 9 is the Open Runtime.
  if (focus && (int)(now - SUSPEND_SINCE(health[1023])) > (int)timeout)
    return focus == OPEN_RUNTIME_BADGE ? OPEN_RT : focus;
  return 0;
}
#ifdef VIOLET_MOTO
// Connectivity MCU stays in reset during the identity transaction.
static unsigned conn_ack(volatile unsigned *spm) {
  return ((spm[0x180 / 4] >> 1) & 1) | (spm[0x184 / 4] & 2);
}
static void write_board(volatile unsigned *reg, unsigned value) {
  *reg = value;
  __asm__ volatile("dsb sy" ::: "memory");
}
static bool await_field(volatile unsigned *reg, unsigned mask,
                        unsigned expected) {
  unsigned start = ticks();
  do {
    if ((*reg & mask) == expected)
      return true;
  } while (ticks() - start < 10 * ticks_per_ms);
  return false;
}
struct conn_backup {
  unsigned map, peri, osc, rom, irq, ctrl, reset, pin1, pin2, rx, tx, btif_gate,
      spm_config;
  bool powered, live, remapped;
};
static struct conn_backup conn_saved;
static volatile unsigned wifi_memory_policy;
static bool wifi_memory_prepared;
static volatile unsigned wifi_memory_checks;
// The Ellis kernel extension (AArch32 and AArch64) installs its board-only cap in the reserved SMC
// slot. No child owns this cap. The kernel makes only the four fixed monitor
// calls of wifi/table.h; the window policy (wifi/windows.h) runs here.
static int ellis_smc(unsigned label, unsigned length, unsigned a, unsigned b, unsigned reply[4]) {
  seL4_SetMR(0, a);
  seL4_SetMR(1, b);
  seL4_MessageInfo_t info = seL4_Call(seL4_CapSMC, seL4_MessageInfo_new(label, 0, 0, length));
  if (seL4_MessageInfo_get_label(info) || seL4_MessageInfo_get_length(info) > 4) return -1;
  for (unsigned i = 0; i < seL4_MessageInfo_get_length(info); i++) reply[i] = seL4_GetMR(i);
  return seL4_MessageInfo_get_length(info);
}
#include "../../platform/sel4/board/wifi/user.h"
#if VM_AARCH64
// How long an automatic sleep to RAM may last: until the earliest deadline a
// process has asked the timekeeper for, but the supervisor's own health
// check (client 0) and Power's (Power passes its own as the sleep's length);
// in `who` whose it is.
static unsigned long long suspend_deadline(unsigned *who) {
  return tk_ready ? tk_earliest(&tk, 1u | (tk.power && tk.power < TK_CLIENTS ? 1u << tk.power : 0), who) : 0;
}
#include "suspend.h"
#endif
static unsigned wifi_memory_request(bool prepare, unsigned reader) {
  volatile unsigned *diag = (void *)0x09202000;
  volatile unsigned *spm = (void *)0x09700000;
  if (prepare) {
    unsigned state = (spm[0x180/4] | spm[0x184/4]) & ((1u<<1) | (1u<<30));
    if (conn_saved.powered || conn_saved.live || conn_saved.remapped || state) return 0x30;
  }
  unsigned profile = *(volatile unsigned *)0x09fffff8;
  if (prepare && profile != 1 && profile != 2) return 0x31;
  if (reader > WIFI_OFFSET) return 0x43;
  ellis_smc_refused = 0;
  unsigned policy = radio_windows_request(prepare, reader);
  // The kernel refused a call: this supervisor and the kernel disagree.
  if (ellis_smc_refused) return 0x43;
  for (unsigned i = 0; i < 8; ++i) diag[18+i] = radio_window_raw[i / 4][i % 4];
  diag[17] = 0x3155504d;
  diag[26] = ++wifi_memory_checks;
  return policy;
}
static unsigned conn_diagnostic[7];
static void restore_rom(void) {
  volatile unsigned *infra = (void *)0x09701000, *reset = (void *)0x09703018;
  volatile unsigned *mcu = (void *)0x09706000, *xo = (void *)0x09707204;
  write_board(reset, 0x88001000u | (*reset & 0x00ffffffu));
  write_board(mcu + 0x150 / 4, conn_saved.irq);
  write_board(xo, conn_saved.osc);
  write_board(mcu + 0x114 / 4, conn_saved.rom);
  if (conn_saved.btif_gate)
    write_board(infra + 0x80 / 4, 1u << 31);
}
static unsigned prepare_conn_rom(void) {
  volatile unsigned *infra = (void *)0x09701000;
  volatile unsigned *mcu = (void *)0x09706000, *xo = (void *)0x09707204;
  conn_diagnostic[5] = mcu[0];
  conn_diagnostic[6] = mcu[1];
  if ((conn_diagnostic[6] & 0xffff) != 0x8a00)
    return 12;
  conn_saved.map = infra[0x380 / 4];
  conn_saved.peri = infra[0x388 / 4];
  conn_saved.osc = *xo;
  conn_saved.rom = mcu[0x114 / 4];
  conn_saved.irq = mcu[0x150 / 4];
  conn_saved.btif_gate = infra[0x90 / 4] & (1u << 31);
  conn_saved.remapped = true;
  write_board(infra + 0x380 / 4, (conn_saved.map & ~0xfffu) | 0x42);
  write_board(infra + 0x388 / 4,
              (conn_saved.peri & 0xf000ffffu) | (0x10u << 16));
  if ((infra[0x380 / 4] & 0xfff) == 0x42 &&
      ((infra[0x388 / 4] >> 16) & 0xfff) == 0x10) {
    return 1;
  }
  return 13;
}
static unsigned radio_domain(unsigned *seen, unsigned *chip, unsigned *clock,
                           unsigned *mailbox, bool finish) {
  volatile unsigned *spm = (void *)0x09700000, *infra = (void *)0x09701000,
                    *gpio = (void *)0x09702000, *reset = (void *)0x09703018;
  volatile unsigned *ctrl = spm + 0x32c / 4;
  unsigned before = *ctrl, reset_before = *reset & 0x00ffffff;
  unsigned pin1 = gpio[0x3f0 / 4], pin2 = gpio[0x3e0 / 4];
  const unsigned rx = (1u << 13) | (1u << 14) | (1u << 16), tx = 1u << 18;
  unsigned rx_before = infra[0x220 / 4] & rx, tx_before = infra[0x250 / 4] & tx;
  *chip = 0;
  *clock = 0;
  *mailbox = 0;
  *seen = conn_ack(spm);
  unsigned status = 4, start;
  if (!finish) {
    conn_diagnostic[0] = before;
    conn_diagnostic[1] = spm[0];
    conn_diagnostic[2] = spm[0x180 / 4];
    conn_diagnostic[3] = spm[0x184 / 4];
    conn_diagnostic[4] = infra[0x228 / 4];
    conn_diagnostic[5] = 0;
    conn_diagnostic[6] = 0;
  }
  if (finish) {
    if (!conn_saved.powered)
      return 2;
    if (conn_saved.remapped) restore_rom();
    conn_saved.live = false;
    before = conn_saved.ctrl;
    reset_before = conn_saved.reset;
    pin1 = conn_saved.pin1;
    pin2 = conn_saved.pin2;
    rx_before = conn_saved.rx;
    tx_before = conn_saved.tx;
    status = 1;
    goto isolate;
  }
  if (conn_saved.powered || conn_saved.live || conn_saved.remapped)
    return 2;
  if (!wifi_memory_prepared)
    return 15;
  conn_saved.ctrl = before;
  conn_saved.reset = reset_before;
  conn_saved.pin1 = pin1;
  conn_saved.pin2 = pin2;
  conn_saved.rx = rx_before;
  conn_saved.tx = tx_before;
  if ((before & 31) != 0x12 || *seen)
    return 2;
  conn_saved.spm_config = spm[0] & 0xffff;
  if (!(conn_saved.spm_config & 1)) {
    write_board(spm, 0x0b160001u | conn_saved.spm_config);
    if (!(spm[0] & 1))
      return 3;
  }
  write_board(gpio + 0x3f0 / 4, (pin1 & 0xffffff88) | 0x11);
  write_board(gpio + 0x3e0 / 4, (pin2 & 0x8888888f) | 0x11111110);
  write_board(reset, 0x88001000 | reset_before);
  write_board(ctrl, before | 4);
  if (!await_field(spm + 0x180 / 4, 2, 2)) {
    write_board(ctrl,before);
    if (!await_field(spm + 0x180 / 4, 2, 0)) return 5;
    goto restore_config;
  }
  write_board(ctrl, before | 12);
  start = ticks();
  do {
    *seen = conn_ack(spm);
    if (*seen == 3)
      break;
  } while (ticks() - start < 10 * ticks_per_ms);
  if (*seen == 3) {
    write_board(ctrl, *ctrl & ~16u);
    write_board(ctrl, *ctrl & ~2u);
    write_board(ctrl, *ctrl | 1u);
    // Release the connectivity bus reset (bit 9) while the ROM CPU stays
    // held in reset (bit 12). The two resets gate different clock domains.
    write_board(reset,0x88001000u | ((*reset & 0x00ffffffu) & ~(1u<<9)));
    write_board(infra + 0x2a4 / 4, (1u << 14) | (1u << 16));
    write_board(infra + 0x2a4 / 4, 1u << 13);
    write_board(infra + 0x2ac / 4, tx);
    status = 7;
    if (await_field(infra + 0x228 / 4, rx, 0) &&
        await_field(infra + 0x250 / 4, tx, 0)) {
      conn_saved.powered = true;
      return 1;
    }
  isolate:
    write_board(infra + 0x2a0 / 4, rx_before & (1u << 13));
    write_board(infra + 0x2a8 / 4, tx_before);
    write_board(infra + 0x2a0 / 4, rx_before & ~(1u << 13));
    // Keep the domain powered and the MCU held in reset if isolation failed.
    if (!await_field(infra + 0x228 / 4, rx, rx_before) ||
        !await_field(infra + 0x250 / 4, tx, tx_before))
      return 10;
    write_board(ctrl, *ctrl | 2u);
    write_board(ctrl, *ctrl | 16u);
    write_board(ctrl, *ctrl & ~1u);
  }
  write_board(ctrl, before | 8);
  write_board(ctrl, before);
  start = ticks();
  while (conn_ack(spm))
    if (ticks() - start >= 10 * ticks_per_ms)
      return 5;
  // Keep the reserved DMA mapping until the domain acknowledges power-off.
  if (conn_saved.remapped) {
    write_board(infra + 0x388 / 4, conn_saved.peri);
    write_board(infra + 0x380 / 4, conn_saved.map);
    conn_saved.remapped = false;
  }
restore_config:
  conn_saved.powered = false;
  write_board(reset, 0x88000000 | reset_before);
  write_board(gpio + 0x3e0 / 4,
              (gpio[0x3e0 / 4] & 0x8888888f) | (pin2 & ~0x8888888fu));
  write_board(gpio+0x3f0/4,(gpio[0x3f0/4]&0xffffff88)|(pin1&~0xffffff88u));
  if (!(conn_saved.spm_config&1)) write_board(spm,0x0b160000u|conn_saved.spm_config);
  return status;
}
#endif
#ifdef VIOLET_MOTO
// Audio clocks and pins, from Motorola's ellis kernel: mt6765 clk tables
// (clk-mt6765.c), AudDrv_Clk_On and the ellis pinctrl overlay. Bits in `want`:
// 1 audio clocks (infra audio + 26 MHz gates, audio_sel = 26 MHz,
// aud_intbus_sel = syspll1_d4), 2 headphone link pins (GPIO136/138/139 mode 1),
// 4 speaker pins (I2S3 on GPIO17-20 mode 6, I2C0 gate), 8 microphone link
// pins (AUD_CLK_MISO and AUD_DAT_MISO0/1 on GPIO140/142/143 mode 1). Zero leaves the
// hardware alone. The survey reports gates, muxes and pin modes either way.
static void set_field(volatile unsigned *reg, unsigned mask, unsigned value) {
  write_board(reg, (*reg & ~mask) | value);
}
static unsigned audio_platform(unsigned want, bool change, unsigned survey[10]) {
  volatile unsigned *top = (void *)0x09708000, *infra = (void *)0x09701000,
                    *gpio = (void *)0x09702000;
  unsigned done = 0;
  if (change && (want & 1)) {
    write_board(infra + 0x8c / 4, 1u << 25);   // ifr_audio
    write_board(infra + 0xa8 / 4, 1u << 4);    // ifr_audio26m
    write_board(top + 0x78 / 4, (3u << 24) | (1u << 31)); // audio_sel: clk26m, ungated
    write_board(top + 0x04 / 4, 1u << 15);
    write_board(top + 0x88 / 4, 3u | (1u << 7));         // aud_intbus_sel: clear, ungate
    write_board(top + 0x84 / 4, 1u);                     // syspll1_d4
    write_board(top + 0x04 / 4, 1u << 16);
    if (!(infra[0x94 / 4] & (1u << 25)) && !(infra[0xac / 4] & (1u << 4))) done |= 1;
  }
  if (change && (want & 2)) {
    set_field(gpio + 0x410 / 4, 0xff0f, 0x1101);
    done |= 2;
  }
  if (change && (want & 8)) {
    set_field(gpio + 0x410 / 4, 0xff0f0000u, 0x11010000u);
    done |= 8;
  }
  if (change && (want & 4)) {
    set_field(gpio + 0x320 / 4, 0xffff0, 0x66660);
    write_board(infra + 0x84 / 4, 1u << 11);   // ifr_i2c_ap
    if (!(infra[0x90 / 4] & (1u << 11))) done |= 4;
  }
  survey[0] = infra[0x90 / 4];
  survey[1] = infra[0x94 / 4];
  survey[2] = infra[0xac / 4];
  survey[3] = top[0x70 / 4];
  survey[4] = top[0x80 / 4];
  survey[5] = gpio[0x320 / 4];
  survey[6] = gpio[0x3a0 / 4];
  survey[7] = gpio[0x3b0 / 4];
  survey[8] = gpio[0x410 / 4];
  survey[9] = 0x41555031; // "AUP1"
  return done;
}
// Camera power, clocks and pins, from Motorola's ellis kernel: the CAM power
// domain (spm_mtcmos_ctrl_cam_pwr and _bus_prot in clk-mt6765-pg.c), camtg_sel
// at 24 MHz (usb20_192m_d8, clk-mt6765.c) and the ellis camera pinctrl
// (mt6762-ellis-camera-sensor-overlay.dtsi). The low byte of `val` names the
// items to change and the next byte their new state:
//   1 CAM power domain and seninf_sel   2 MCLK0: camtg 24 MHz, GPIO99 CMMCLK0
//   4 AVDD switch (GPIO92)   8 rear reset (GPIO101, high = running)
//   16 front reset (GPIO102) 32 I2C2 pins (GPIO103/104) and its clocks
//   64 MIPI CSI0 26 MHz gate 128 torch (GPIO154)
// The survey reports what the hardware shows either way.
static void gpio_out(volatile unsigned *gpio, unsigned pin, bool high) {
  unsigned bank = pin / 32 * 0x10 / 4, bit = 1u << (pin % 32);
  write_board(gpio + 0x300 / 4 + pin / 8 * 4 + 2, 0xfu << (pin % 8 * 4)); // mode 0 (GPIO)
  write_board(gpio + 0x100 / 4 + bank + (high ? 1 : 2), bit);              // DOUT set/clear
  write_board(gpio + 0x000 / 4 + bank + 1, bit);                           // DIR set: output
}
static void gpio_mode(volatile unsigned *gpio, unsigned pin, unsigned mode) {
  set_field(gpio + 0x300 / 4 + pin / 8 * 4, 0xfu << (pin % 8 * 4), mode << (pin % 8 * 4));
}
static unsigned camera_platform(unsigned val, bool change, unsigned survey[10]) {
  volatile unsigned *top = (void *)0x09708000, *infra = (void *)0x09701000,
                    *gpio = (void *)0x09702000, *spm = (void *)0x09700000,
                    *apmixed = (void *)0x0970d000, *smi = (void *)0x0970e000,
                    *mmsys = (void *)0x0970f000;
  volatile unsigned *cam = spm + 0x344 / 4;
  unsigned which = change ? val & 0xff : 0, on = val >> 8, done = 0;
  if (which & 1) {
    if (!(spm[0] & 1)) write_board(spm, 0x0b160001u | (spm[0] & 0xffff));
    if (on & 1) {
      write_board(cam, *cam | 4);   // PWR_ON
      write_board(cam, *cam | 8);   // PWR_ON_2ND
      bool up = await_field(spm + 0x180 / 4, 1u << 25, 1u << 25) &&
                await_field(spm + 0x184 / 4, 1u << 25, 1u << 25);
      write_board(cam, *cam & ~16u); // PWR_CLK_DIS
      write_board(cam, *cam & ~2u);  // PWR_ISO
      write_board(cam, *cam | 1);    // PWR_RST_B
      write_board(cam, *cam & ~(1u << 8));
      up = up && await_field(cam, 1u << 12, 0);
      write_board(cam, *cam & ~(1u << 9));
      up = up && await_field(cam, 1u << 13, 0);
      write_board(infra + 0x2a4 / 4, 1u << 20);              // bus protect step 2
      write_board(smi + 0x3c8 / 4, 1u << 3);                 // SMI clamp
      write_board(infra + 0x2ac / 4, (1u << 19) | (1u << 21)); // bus protect step 1
      write_board(mmsys + 0x108 / 4, 1u << 25); // mm_smi_cam_ck: SMI larb3's bridge (gals-cam2mm)
      // seninf_sel, the sensor interfaces' clock: univpll1_d4 (312 MHz), ungated.
      write_board(top + 0xa8 / 4, (3u << 16) | (1u << 23));
      write_board(top + 0xa4 / 4, 1u << 16);
      write_board(top + 0x04 / 4, 1u << 26);
      // camtm_sel, the receivers' timing clock: univpll2_d2 (208 MHz), ungated.
      write_board(top + 0xb8 / 4, (3u << 8) | (1u << 15));
      write_board(top + 0xb4 / 4, 3u << 8);
      write_board(top + 0x04 / 4, 1u << 29);
      if (up) done |= 1;
    } else {
      write_board(infra + 0x2a8 / 4, (1u << 19) | (1u << 21));
      bool idle = await_field(infra + 0x258 / 4, (1u << 19) | (1u << 21), (1u << 19) | (1u << 21));
      write_board(infra + 0x2a0 / 4, 1u << 20);
      idle = idle && await_field(infra + 0x228 / 4, 1u << 20, 1u << 20);
      write_board(smi + 0x3c4 / 4, 1u << 3);
      idle = idle && await_field(smi + 0x3c0 / 4, 1u << 3, 1u << 3);
      write_board(top + 0xa4 / 4, 1u << 23); // gate seninf_sel
      write_board(mmsys + 0x104 / 4, 1u << 25);
      write_board(top + 0xb4 / 4, 1u << 15); // and camtm_sel
      write_board(cam, *cam | (3u << 8));
      idle = idle && await_field(cam, 3u << 12, 3u << 12);
      write_board(cam, *cam | 2);
      write_board(cam, *cam | 16);
      write_board(cam, *cam & ~1u);
      write_board(cam, *cam & ~4u);
      write_board(cam, *cam & ~8u);
      idle = idle && await_field(spm + 0x180 / 4, 1u << 25, 0) &&
             await_field(spm + 0x184 / 4, 1u << 25, 0);
      if (idle) done |= 1;
    }
  }
  if (which & 2) {
    if (on & 2) {
      write_board(top + 0x58 / 4, (7u << 16) | (1u << 23)); // camtg_sel: clear, ungate
      write_board(top + 0x54 / 4, 1u << 16);                // usb20_192m_d8 = 24 MHz
      write_board(top + 0x04 / 4, 1u << 6);
      gpio_mode(gpio, 99, 1);
    } else {
      gpio_out(gpio, 99, false);
      write_board(top + 0x54 / 4, 1u << 23);
    }
    done |= 2;
  }
  if (which & 4) gpio_out(gpio, 92, on & 4), done |= 4;
  if (which & 8) gpio_out(gpio, 101, on & 8), done |= 8;
  if (which & 16) gpio_out(gpio, 102, on & 16), done |= 16;
  if (which & 32) {
    gpio_mode(gpio, 103, 1);
    gpio_mode(gpio, 104, 1);
    write_board(infra + 0x84 / 4, 1u << 11); // ifr_i2c_ap
    // I2C2 is a shared, arbitrated bus: its arbiter and IMM clocks
    // (ifr_i2c2a, ifr_i2c2_imm) must run too.
    write_board(infra + 0xa8 / 4, (1u << 23) | (1u << 24));
    if (!(infra[0x90 / 4] & (1u << 11)) && !(infra[0xac / 4] & (3u << 23))) done |= 32;
  }
  if (which & 64) {
    // mipic0_26m and mipic1_26m (clk-mt6765.c GATE_APMIXED 6 and 11)
    set_field(apmixed + 0x14 / 4, (1u << 6) | (1u << 11), (on & 64) ? (1u << 6) | (1u << 11) : 0);
    done |= 64;
  }
  if (which & 128) gpio_out(gpio, 154, on & 128), done |= 128;
  survey[0] = *cam;
  survey[1] = spm[0x180 / 4];
  survey[2] = infra[0xac / 4];  // infra gates: I2C2 arbiter and IMM
  survey[3] = (top[0x50 / 4] >> 16 & 0xff) | (top[0xa0 / 4] >> 16 & 0xff) << 8 |
              (top[0xb0 / 4] >> 8 & 0xff) << 16; // camtg_sel, seninf_sel, camtm_sel
  survey[4] = gpio[0x3b0 / 4];  // GPIO88-95 modes
  survey[5] = gpio[0x3c0 / 4];  // GPIO96-103 modes
  survey[6] = gpio[0x130 / 4];  // GPIO96-127 levels
  // GPIO96-111 input levels (SCL 103, SDA 104), and how often MCLK (99) changed in 256 reads.
  unsigned toggles = 0, last = gpio[0x230 / 4];
  for (unsigned i = 0; i < 256; i++) {
    unsigned now = gpio[0x230 / 4];
    toggles += ((now ^ last) >> 3) & 1;
    last = now;
  }
  survey[7] = (last & 0xffff) | toggles << 16;
  survey[8] = (apmixed[0x14 / 4] & 0xffff) | (mmsys[0x100 / 4] >> 25 & 1) << 16;
  survey[9] = infra[0x258 / 4] | (smi[0x3c0 / 4] & 8) << 28;
  return done;
}
#endif
// Full-system updates. Storage (services/storage/slotwrite.rs) writes the
// inactive boot slot for Settings or the Agent and hashes what it reads
// back; only the supervisor may make that slot the next one booted, after
// checking the manifest's signature, target and version and that Storage's
// digest is the signed one. "OTA1" checks the manifest alone (before the
// image is sent), "OTA2" checks everything and switches. A system the
// phone's owner built (key ID 3, ota.rs) needs, besides, the approval the
// person gave it on Display, which Storage keeps and the asker cannot.
// "OTA4" starts the proven system in the other slot again, as it is: Storage
// does it only once the person has approved that too.
enum { OTA_CHECK = 0x3141544f, OTA_APPLY = 0x3241544f, OTA_BACK = 0x3441544f, OTA_OWNER_KEY = 3 };
static bool ota_storage(unsigned op, unsigned value, const unsigned in[8], unsigned out[12]) {
  for (unsigned i = 0; i < 14; i++) seL4_SetMR(i, 0);
  seL4_SetMR(0, op);
  seL4_SetMR(2, value);
  for (unsigned i = 0; in && i < 8; i++) seL4_SetMR(4 + i, in[i]);
  seL4_MessageInfo_t reply = storage_call(14);
  if (seL4_MessageInfo_get_length(reply) != 14 || seL4_GetMR(0) != 0) return false;
  // out: value, arg, then the 40 bytes of data and tail.
  for (unsigned i = 0; out && i < 12; i++) out[i] = seL4_GetMR(2 + i);
  return true;
}
#if defined(VIOLET_MOTO) && VM_AARCH64
// The AArch64 handset: ask Storage to mark the boot slot the loader saw LK
// start (diagnostic word 66, "SL" and 1 or 2) successful, the stock HAL's
// MarkBootSuccessful on misc's bootloader_control (targets/moto-g-pure/emmc.rs
// mark_running_slot). For USB Diagnostics (request 0x5a, "VSL1"): word 67
// Storage's status (0 done), 68 the attempts, 69 whether it wrote, 70 the
// slot, 71-78 the record as read, 79-80 its slot halfwords afterwards.
static bool mark_running_slot(void) {
  volatile unsigned *diag = (void *)0x09202000;
  for (unsigned i = 0; i < 14; i++) seL4_SetMR(i, 0);
  seL4_SetMR(0, 0x4f54414b);
  seL4_SetMR(2, diag[66]);
  seL4_MessageInfo_t reply = storage_call(14);
  unsigned status = seL4_MessageInfo_get_length(reply) == 14 ? (unsigned)seL4_GetMR(0) : 0xffffffffu;
  diag[68] += 1;
  if (status == 0)
    for (unsigned i = 0; i < 12; i++) diag[69 + i] = (unsigned)seL4_GetMR(2 + i);
  __sync_synchronize();
  diag[67] = status;
  return status == 0;
}
#endif
// Bytes `at` to `end` of the manifest Storage holds, 40 at a time.
static bool ota_manifest(unsigned manifest[128], unsigned at, unsigned end) {
  unsigned words[12];
  for (; at < end; at += 40) {
    unsigned from = at > 512 - 40 ? 512 - 40 : at;
    if (!ota_storage(0x4f54414d, from, 0, words)) return false;
    for (unsigned i = 0; i < 10; i++) manifest[from / 4 + i] = words[2 + i];
  }
  return true;
}
// The manifest's version by the rules of its key (ota.rs), or 0 with *why.
static unsigned ota_checked(const unsigned manifest[128], unsigned slot, const unsigned *digest, unsigned *sectors, unsigned *why) {
  unsigned words[12];
  const unsigned char *bytes = (const unsigned char *)manifest, *read_back = (const unsigned char *)digest;
  if (manifest[1] != OTA_OWNER_KEY) return ota_verify(bytes, slot, read_back, sectors, why);
  bool approved = ota_storage(0x4f544150, 0, 0, words);
  return ota_verify_owner(bytes, slot, read_back, approved ? (const unsigned char *)&words[2] : 0, sectors, why);
}
// The update's version, or 0 with *why set (ota.rs; 8: Storage refused or
// has no inactive slot, 9: the switch itself failed, 10: an owner's system
// that is right in every way but not approved). What it is, either way:
// *sectors of image (0 when the manifest is refused) and its *key.
static unsigned ota_request(bool apply, unsigned *why, unsigned *sectors, unsigned *key) {
  unsigned info[12], words[12], manifest[128], digest[8];
  *why = 8;
  if (!procs[STORAGE].package || !ota_storage(0x4f544149, 0, 0, info) || info[0] < 2) return 0;
  if (!ota_manifest(manifest, 0, 128)) return 0;
  *key = manifest[1];
  if (*key == OTA_OWNER_KEY && !ota_manifest(manifest, 160, 512)) return 0;
  unsigned version = ota_checked(manifest, info[0], 0, sectors, why);
  if (!version || !apply) return version;
  *why = 8;
  if (!ota_storage(0x4f544144, *sectors, 0, words) || words[0] != *sectors) return 0;
  for (unsigned i = 0; i < 8; i++) digest[i] = words[2 + i];
  version = ota_checked(manifest, info[0], digest, sectors, why);
  if (!version) return 0;
  *why = 9;
  return ota_storage(0x4f544153, *sectors, digest, 0) ? version : 0;
}
// 1 once the other slot's proven system starts next, or 0 with *why (8 as
// above; 9: not approved, nothing to go back to, or the switch failed).
static unsigned ota_back(unsigned *why) {
  unsigned info[12];
  *why = 8;
  if (!procs[STORAGE].package || !ota_storage(0x4f544149, 0, 0, info) || info[0] < 2) return 0;
  *why = 9;
  return ota_storage(0x4f544142, 0, 0, 0);
}
#if defined(VIOLET_MOTO) && VM_AARCH64
// The watch page (watch.h) into this supervisor and every process of the
// group, once wire() has made them all. A process it cannot be mapped into
// (no page, the address taken) just gets no WATCH_MAGIC and writes nothing;
// nothing here stops the boot.
static void watch_map(void) {
  watch_root = 0;
  watch_mask = 0;
  if (!watch_frame) return;
  seL4_ARM_Page_GetAddress_t a = seL4_ARM_Page_GetAddress(watch_frame);
  if (a.error || a.paddr != WATCH_PA) return;
  for (unsigned id = 0; id < TOTAL; id++) {
    if (boot->empty.end - next_slot < 64) return;
    // 2 is the header's slot (no catalog has the stopwatch on the handset).
    if (id == WATCH || (id && (!procs[id].package || !procs[id].task.pd))) continue;
    seL4_CPtr copy = next_slot++;
    if (seL4_CNode_Copy(seL4_CapInitThreadCNode, copy, SEL4_DEPTH, seL4_CapInitThreadCNode, watch_frame, SEL4_DEPTH,
                        seL4_AllRights))
      continue;
    // Uncached (no seL4_ARM_PageCacheable): every store is in DRAM when the
    // watchdog resets the SoC. A process's table for WATCH_VA is its IPC
    // buffer's; the supervisor's is made here.
    seL4_Error e = id ? seL4_ARM_Page_Map(copy, procs[id].task.pd, WATCH_VA, seL4_AllRights, seL4_ARM_ExecuteNever)
                      : seL4_ARM_Page_Map(copy, bootstrap.pd, WATCH_ROOT_VA, seL4_AllRights, seL4_ARM_ExecuteNever);
    if (e) {
      seL4_CNode_Delete(seL4_CapInitThreadCNode, copy, SEL4_DEPTH);
      continue;
    }
    if (id)
      watch_mask |= 1u << id;
    else
      watch_root = (volatile unsigned *)WATCH_ROOT_VA;
  }
  if (watch_root) {
    for (unsigned copy = 0; copy < 2; copy++) {
      volatile unsigned *h = watch_root + copy * WATCH_MIRROR / 4 + 4 * WATCH_HEADER;
      h[0] = WATCH_MAGIC;
      h[1] = generation;
      h[2] = watch_ms();
      h[3] = 0;
    }
  }
}
#endif
void root_main(seL4_BootInfo *bi) {
  unsigned freq = vm_counter_frequency();
  ticks_per_ms = freq / 1000;
  unsigned faults = 0;
  boot = bi;
  seL4_SetIPCBuffer(bi->ipcBuffer);
#if defined(VIOLET_MOTO) && VM_AARCH64
  suspend_cores = (unsigned)bi->numNodes;
#endif
  for (;;) {
    wire();
#if defined(VIOLET_MOTO) && VM_AARCH64
    watch_map();
#endif
#ifdef VIOLET_FOGONA
    fogona_usb_start();
#ifdef FOGONA_WLAN_LOADER
    fogona_start_modem();
#endif
#endif
#ifdef VIOLET_MOTO
    record_boot_stage(5);
    ((volatile unsigned *)0x09202000)[16] = *(volatile unsigned *)0x09fffff4;
    wifi_memory_policy = 0;
    wifi_memory_prepared = false;
#endif
#ifdef VIOLET_TEST_ISOLATION
    // Execute a single load in the launcher's real CSpace and VSpace.
    // Its fault endpoint is the same one used for production supervision.
    extern const unsigned probe_image[];
    seL4_UserContext regs = {.pc = BASE, .sp = STACK_TOP, .VM_ARG0 = report[0]};
    fill_frame(procs[LAUNCHER].frames[0], (const unsigned char *)probe_image,
               8);
    check(seL4_TCB_WriteRegisters(procs[LAUNCHER].task.thread, 1, 0,
                                  sizeof(regs) / sizeof(seL4_Word), &regs));
#else
    for (unsigned i = RUNTIME; i < COUNT; i++)
      if (i <= PACKAGES && procs[i].package)
        start(i);
    for (unsigned w = FIRST_WORKER; w < TOTAL; w++)
      if (procs[w].package) {
#ifdef VIOLET_FOGONA
        fg_started_mask |= 1u << w;
#endif
        start(w);
      }
    start(LAUNCHER);
#ifdef VIOLET_MOTO
    boot_stage(3);
#endif
    volatile unsigned *health = (void *)LANE_BASE;
    unsigned healthy_since = ticks();
    bool settled = false;
    bool open_stopped = false; // Home and every app are gone: not a slot to keep
    ota_mark_restart();
    health[1021] = healthy_since;
    unsigned limit = freq * (report[5] == 1 ? 2 : 20);
    check(seL4_TCB_SetPriority(seL4_CapInitThreadTCB, seL4_CapInitThreadTCB,
                               100));
#endif
    for (;;) {
      // A whole word: the kernel stores one there (64 bits on AArch64).
      seL4_Word badge = 0;
#ifdef VIOLET_TEST_ISOLATION
      seL4_MessageInfo_t msg = IPC_RECV(life, &badge, root_reply);
#else
      // Blocks until a message or the next health check when the timekeeper runs.
      watch_self(WATCH_WAIT, 0, 0);
      seL4_MessageInfo_t msg = timekeeper_receive(life, &badge);
      open_faulted = badge == 16 + OPEN_RT; // a fault message, not the stall check below
      watch_self(WATCH_SERVE, (unsigned)badge, badge ? seL4_GetMR(0) << 24 | (seL4_GetMR(1) & 0xffff) << 8 | (seL4_GetMR(2) & 0xff) : 0);
#ifdef VIOLET_MOTO
      if (usb_trial_bytes && ticks64() >= usb_deadline) {
        usb_last_failure = USB_TIMEOUT;
        usb_trial_bytes = 0;
        break;
      }
#endif
      if (!badge) {
#ifdef VIOLET_FOGONA
        fogona_watchdog_tick();
#endif
#ifdef VIOLET_MOTO
        // Never 0, which Touch reads as no heartbeat at all.
        if (touch_heartbeat) *touch_heartbeat = ++heartbeat ? heartbeat : ++heartbeat;
        loadmeter_kick();
#if VM_AARCH64 && defined(VIOLET_DISPLAY_OVERLAY)
        if (procs[DISPLAY].task.pd) display_iommu_watch();
#endif
        volatile unsigned *diag = (void *)0x09202000;
        volatile unsigned *ready = (void *)(LANE_BASE + 0xf80);
        diag[0] = generation;
        diag[1] = health[1022];
        diag[2] = report[4];
        if (ready[0] && !diag[3]) {
          __sync_synchronize();
          for (unsigned i = 1; i < 12; i++) diag[i+3] = ready[i];
          __sync_synchronize();
          diag[3] = 1;
        }
#endif
        unsigned id = stalled(limit);
        if (id)
          badge = 16 + id;
        else {
          if (ticks() - healthy_since > limit) {
            faults = 0;
            // A healthy period ends the catalog's trial and keeps its floors.
            if (!settled) {
              settled = true;
#ifdef VIOLET_FOGONA
              fg_healthy = 1;
#endif
              package_trial_healthy();
            }
            // And the boot slot: the bootloader stops spending its tries on
            // it (Storage writes nothing if it is already marked). A request
            // Storage could not carry out is sent again a little later. Not
            // before Storage serves (storage_call): its start can take
            // minutes, and this loop must not wait in it.
#if defined(VIOLET_MOTO) && VM_AARCH64
            if (procs[STORAGE].package && storage_serving() && ota_mark_due(settled && !open_stopped, ticks()))
              ota_mark_result(mark_running_slot(), ticks(), freq);
#else
            if (procs[STORAGE].package && storage_serving() && ota_mark_due(settled && !open_stopped, ticks())) {
#ifdef VIOLET_FOGONA
              unsigned result[12] = {0};
              fg_mark_attempts++;
              bool ok = ota_storage(0x4f54414b, 0, 0, result);
              // A system that is only tried is held, not marked: the next
              // restart goes back unless its owner keeps it (Display).
              fg_mark_result = trial_mark_result(ok, result[0]);
              ota_mark_result(fg_mark_result != TRIAL_MARK_FAILED, ticks(), freq);
              if (fg_mark_result == TRIAL_MARK_HELD) ota_mark_hold();
#else
              ota_mark_result(ota_storage(0x4f54414b, 0, 0, 0), ticks(), freq);
#endif
            }
#endif
          }
          seL4_Yield();
          continue;
        }
      }
#endif
      // An Open Runtime fault stops open apps only: record it and suspend. A
      // just-installed catalog still rolls back, as for any other component.
      if (badge == 16 + OPEN_RT && source != 1) {
        // The first fault's label and words are kept: the runtime's own stop
        // after a fault it cannot contain (label 0) would hide them.
        if (!open_fault[0] || seL4_MessageInfo_get_label(msg)) {
          open_fault[1] = seL4_MessageInfo_get_label(msg);
          for (unsigned i = 0; i < 4; i++) open_fault[2 + i] = seL4_GetMR(i);
        }
        open_fault[0] = 0x544c4146; // "FALT"
#ifdef VIOLET_MOTO
        for (unsigned i = 0; i < 6; i++) ((volatile unsigned *)0x09202000)[40 + i] = open_fault[i];
#endif
        if (open_warm_restart()) continue; // contained: the runtime closes one app and goes on
        check(seL4_TCB_Suspend(procs[OPEN_RT].task.thread));
#ifndef VIOLET_TEST_ISOLATION
        open_stopped = true;
#endif
        continue;
      }
      if (badge >= 16) {
#if VM_AARCH64
        // The last fault: who, the fault's label and its first message words
        // (on AArch64 a VM fault is pc, address, prefetch, status).
        last_fault[0] = (unsigned)badge - 16;
        last_fault[1] = seL4_MessageInfo_get_label(msg);
        for (unsigned i = 0; i < 4; i++) last_fault[2 + i] = (unsigned)seL4_GetMR(i);
        // A process manager panic: in place of the handler's pc and stack,
        // the return addresses it found on its stack, two to a word
        // ((address - 0x100000) / 4, low half first; README "Faults").
        if (badge == 16 + PROCMGR && pm_status_view) {
          volatile unsigned *pm = (void *)PM_STATUS_VIEW;
          if (pm[PM_PANIC] == PM_PANIC_MAGIC)
            for (unsigned i = 0; i < 4; i++) last_fault[2 + i] = pm[PM_PANIC + 1 + i];
        }
#ifdef VIOLET_MOTO
        // For USB Diagnostics (request 0x59, "VAR1"), words 55-60.
        for (unsigned i = 0; i < 6; i++) ((volatile unsigned *)0x09202000)[55 + i] = last_fault[i];
#endif
#endif
        // The network bridge alone starts again; nothing else is touched.
        if (badge == 16 + NET && net_warm_restart()) continue;
        // So does the Bluetooth service.
        if (badge == 16 + BT && bt_warm_restart()) continue;
        if (badge == 16 + FILES && files_warm_restart()) continue;
#ifdef VIOLET_TEST_ISOLATION
        if (seL4_MessageInfo_get_label(msg) == seL4_Fault_VMFault &&
            seL4_GetMR(1) == report[0])
          report[1] = report[0];
        stop();
#endif
#ifdef VIOLET_MOTO
        if (badge == 16 + USB_DIAG) {
          if (usb_trial_bytes) { usb_last_failure = USB_FAULT; usb_trial_bytes = 0; break; }
          if (procs[USB_DIAG].package != factory_usb) { usb_factory_only = true; break; }
          check(seL4_TCB_Suspend(procs[USB_DIAG].task.thread));
          continue;
        }
#endif
#ifdef VIOLET_MOTO
        if (usb_trial_bytes) { usb_last_failure = USB_DEPENDENCY_FAULT; usb_trial_bytes = 0; break; }
        // Only a catalog still on trial is thrown away. One that has run
        // healthy, or was found at power-on, restarts as it is: a crash must
        // not bring back the older packages of the other bank or the factory.
        if (source == 3 && package_trial_fault_rejects()) {
          // Freeze clients before taking the controller back from Storage.
          for (unsigned id=1; id<TOTAL; ++id)
            if (procs[id].task.thread) check(seL4_TCB_Suspend(procs[id].task.thread));
          volatile unsigned *msdc=(void*)0x0a000000;
          unsigned begin=ticks();
          while ((msdc[0x3c/4]&3) && ticks()-begin<100*ticks_per_ms) {}
          if (!(msdc[0x3c/4]&3) && volume_reject(volume_bank))
            volume_bank=volume_load(local_catalog);
          else volume_bank=0;
          source=volume_bank?3:0;
        }
#endif
        if (++faults >= 5)
          stop();
        unsigned failed = badge - 16;
        report[4] = failed >= FIRST_WORKER && failed < USB_DIAG ? RUNTIME : failed;
#ifdef VIOLET_QEMU
        // As on the handset: only an installed catalog still on trial is rejected.
        if (source == 3 && package_trial_fault_rejects() && !volume_reject(volume_bank))
          stop();
        if (source == 1)
          source = 2;
        else if (source == 2)
          source = 0;
#endif
        break;
      }
      unsigned op = seL4_GetMR(0), key = seL4_GetMR(1), val = seL4_GetMR(2),
               result = 0, error = 2;
#ifdef VIOLET_MOTO
      if (badge == AUDIO_LIFE_BADGE && key == AUDIO_PLATFORM &&
          seL4_MessageInfo_get_length(msg) == 14 && (op == GET || (op == EXECUTE && val <= 15))) {
        unsigned survey[10];
        result = audio_platform(op == EXECUTE ? val : 0, op == EXECUTE, survey);
        for (unsigned i = 0; i < 10; i++) seL4_SetMR(4 + i, survey[i]);
        seL4_SetMR(0, 0);
        seL4_SetMR(2, result);
        IPC_REPLY(root_reply, seL4_MessageInfo_new(0, 0, 0, 14));
        continue;
      }
#if VM_AARCH64
      // Power's suspend to RAM and its secure-monitor questions (suspend.h).
      if (badge == POWER && key == SUSPEND_PLATFORM && seL4_MessageInfo_get_length(msg) == 14 &&
          (op == GET || op == EXECUTE)) {
        unsigned words[10];
        static const struct suspend_io io = {(volatile unsigned *)0x09703000, (volatile unsigned *)0x09713000,
                                             (volatile unsigned *)0x09714000, (volatile unsigned *)0x09715000,
                                             (volatile unsigned *)0x09700000, (volatile unsigned *)0x09718000,
                                             (volatile unsigned *)0x09716000, (volatile unsigned *)0x09fffb00,
                                             (volatile unsigned *)0x09719000, (volatile unsigned *)0x0971a000};
        result = suspend_request(&io, op, val, seL4_GetMR(3), words);
        for (unsigned i = 0; i < 10; i++) seL4_SetMR(4 + i, words[i]);
        seL4_SetMR(0, 0);
        seL4_SetMR(2, result);
        IPC_REPLY(root_reply, seL4_MessageInfo_new(0, 0, 0, 14));
        continue;
      }
#endif
      if (badge == CAMERA_LIFE_BADGE && key == CAMERA_PLATFORM &&
          seL4_MessageInfo_get_length(msg) == 14 && (op == GET || (op == EXECUTE && val <= 0xffff))) {
        unsigned survey[10];
        result = camera_platform(val, op == EXECUTE, survey);
        for (unsigned i = 0; i < 10; i++) seL4_SetMR(4 + i, survey[i]);
        seL4_SetMR(0, 0);
        seL4_SetMR(2, result);
        seL4_Reply(seL4_MessageInfo_new(0, 0, 0, 14));
        continue;
      }
      if (badge == USB_TRANSFER_BADGE && op == EXECUTE && seL4_MessageInfo_get_length(msg)==14) {
        unsigned n=seL4_GetMR(3), ok=0;
        if (key == 0x6d) {
          seL4_SetMR(0,0);
          seL4_SetMR(2,procs[USB_DIAG].package->crc);
          seL4_SetMR(3,usb_trial_bytes ? generation : 0);
          seL4_SetMR(4,usb_last_failure);
          IPC_REPLY(root_reply, seL4_MessageInfo_new(0,0,0,5));
          continue;
        } else if (key == 0x6e && usb_trial_bytes && val == usb_trial_generation) {
          if (update_catalog(USB_DIAG,false)) {
            usb_factory_only = false;
            usb_last_failure = USB_HEALTHY;
            usb_trial_bytes = 0;
            break;
          }
        } else if (usb_trial_bytes && key != 0x63) {
          // A candidate can report health; privileged controls resume after confirmation.
          ok = 0;
        } else if (key == 0x6a || key == 0x6b) {
          unsigned words[9];
          for (unsigned i = 0; i < 9; ++i) words[i] = seL4_GetMR(4+i);
          if (key == 0x6a && val && n && n <= 32) {
            memset(profile_key, 0, sizeof(profile_key));
            memcpy(profile_name, words, n);
            profile_length = n;
            profile_transaction = val;
            profile_ready = false;
            profile_pending = true;
            ok = 1;
          } else if (key == 0x6b && profile_pending && val == profile_transaction && n == 36 && words[8] >= 1704067200u) {
            memcpy(profile_key, words, 32);
            profile_epoch = words[8];
            profile_ticks = ticks64();
            profile_ready = true;
            profile_pending = false;
            ok = 1;
          }
          for (unsigned i = 0; i < 14; ++i) seL4_SetMR(i, 0);
          seL4_SetMR(0, ok ? 0 : 2);
          IPC_REPLY(root_reply, seL4_MessageInfo_new(0,0,0,1));
          continue;
        } else if (key == 0x66 || key == 0x67) {
          unsigned words[10];
          for (unsigned i=0; i<10; i++) words[i]=seL4_GetMR(4+i);
          package_authorized = false;
          if (key == 0x66) {
            signature_started = valid_inbox() && (inbox->id == RADIO || inbox->id == USB_DIAG) && n == 40;
            if (signature_started) memcpy(package_signature, words, 40);
            ok = signature_started;
          } else {
            if (signature_started && n && n <= sizeof(package_signature)-40) {
              memcpy(package_signature+40, words, n);
              package_authorized = signed_update(40+n);
            }
            signature_started = false;
            ok = package_authorized;
          }
        } else if (key == 0x68) {
          if (package_authorized) {
            package_authorized = false;
            if (!package_floor_installs(inbox->id, package_version(inbox))) {
              // Older than a version that has already run.
            } else if (inbox->id == USB_DIAG) {
              usb_trial_bytes = uploaded;
              memcpy(usb_scratch,inbox,usb_trial_bytes);
              break;
            }
            if (update_catalog(RADIO, false)) break;
          }
        } else if (key == 0x64) {
          // Read just the stopwatch checkpoint through the storage owner.
          seL4_SetMR(0, 0);
          seL4_SetMR(1, 0);
          seL4_MessageInfo_t reply = storage_call(2);
          unsigned saved = seL4_GetMR(1);
          ok = seL4_MessageInfo_get_length(reply) == 2 && seL4_GetMR(0);
          seL4_SetMR(0, ok ? 0 : 3);
          seL4_SetMR(2, saved);
          IPC_REPLY(root_reply, seL4_MessageInfo_new(0,0,0,14));
          continue;
        } else if (key == 0x65 && storage_serving()) {
          // Stop new writes and serialize the final flush with Storage's outstanding work.
          // (Not before Storage serves: refused, nothing is suspended.)
          for (unsigned id = 1; id < TOTAL; id++)
            if (id != STORAGE && procs[id].running) check(seL4_TCB_Suspend(procs[id].task.thread));
          seL4_SetMR(0, 0x56464c53);
          seL4_MessageInfo_t reply = storage_call(14);
          if (seL4_MessageInfo_get_length(reply) == 14 && seL4_GetMR(0) == 0) {
            // A warm reset with the connectivity domain still powered (for example
            // while hosting the relay access point) can stop the next boot of slot B.
            if (conn_saved.powered) {
              unsigned seen = 0, chip = 0, clock = 0, mailbox = 0;
              radio_domain(&seen, &chip, &clock, &mailbox, true);
            }
            volatile unsigned *reset = (void *)0x09703014;
            for (;;) { *reset = 0x1209; __asm__ volatile("dsb sy" ::: "memory"); }
          }
          for (unsigned id = 1; id < TOTAL; id++)
            if (id != STORAGE && procs[id].running) check(seL4_TCB_Resume(procs[id].task.thread));
        } else if (key == 0x69 || (key==0x6c && val && profile_ready)) {
          join_job = key==0x6c ? val : 0;
          volatile unsigned *generation=(void *)(LANE_BASE+982*sizeof(unsigned));
          if (++*generation==0) ++*generation;
          ok = 1;
        } else if(key==0x63) {
          ((volatile unsigned *)LANE_BASE)[980]=val;
          ((volatile unsigned *)LANE_BASE)[981]=n;ok=1;
        } else if(key==0x60) { // New upload invalidates every previous partial package.
          package_authorized = signature_started = false;
          uploaded=upload_size=0;
          if(val>=sizeof(*inbox)+SIGNATURE && val<=sizeof(*inbox)+SERVICE_WINDOW+SIGNATURE) {
            upload_size=val;upload_crc=n;ok=1;
          }
        } else if(key==0x61 && n && n<=40 && val==uploaded && n<=upload_size-uploaded) {
          unsigned words[10];
          for(unsigned i=0;i<10;i++) words[i]=seL4_GetMR(4+i);
          memcpy((unsigned char *)inbox+uploaded,words,n);
          uploaded+=n;ok=1;
          if(uploaded==upload_size && (crc32((const unsigned char*)inbox,uploaded)!=upload_crc ||
              !valid_package(inbox,uploaded) || sizeof(*inbox)+inbox->size+SIGNATURE!=uploaded)) {
            upload_size=uploaded=0;ok=0;
          }
        } else if(key==0x62) { ok=1; }
        seL4_SetMR(0,ok?0:2);seL4_SetMR(1,upload_size);seL4_SetMR(2,uploaded);
        seL4_SetMR(3,procs[RADIO].package?procs[RADIO].package->crc:0);
        seL4_SetMR(4,(key==0x62 && valid_inbox())?inbox->id:0);seL4_SetMR(5,volume_bank);
        IPC_REPLY(root_reply, seL4_MessageInfo_new(0,0,0,14));continue;
      }
#endif
#ifdef VIOLET_MOTO
      if (badge==RADIO && op==GET && key==0x4060 && join_job && profile_ready &&
          seL4_MessageInfo_get_length(msg)==14) {
        unsigned words[8]={0};
        memcpy(words,profile_name,profile_length);
        seL4_SetMR(0,0);seL4_SetMR(2,profile_length);seL4_SetMR(3,join_job);
        for(unsigned i=0;i<8;i++) seL4_SetMR(4+i,words[i]);
        join_job=0;
        IPC_REPLY(root_reply, seL4_MessageInfo_new(0,0,0,14));continue;
      }
      if (badge == RADIO && op == GET && key == 0x405d &&
          seL4_MessageInfo_get_length(msg) == 14) {
        unsigned words[8];
        for (unsigned i=0;i<8;i++) words[i]=seL4_GetMR(4+i);
        bool ok=profile_ready && val == profile_length && !memcmp(words, profile_name, val);
        for (unsigned i=0;i<14;i++) seL4_SetMR(i,0);
        if (ok) {
          memcpy(words,profile_key,sizeof(words));
          for (unsigned i=0;i<8;i++) seL4_SetMR(4+i,words[i]);
        }
        seL4_SetMR(0,ok ? 0 : 3);
        IPC_REPLY(root_reply, seL4_MessageInfo_new(0,0,0,14));
        continue;
      }
#endif
      for (unsigned i = 0; i < 14; i++)
        seL4_SetMR(i, 0);
#ifdef VIOLET_MOTO
      if (badge == RADIO && key == 0x405e && op == GET && profile_ready &&
          seL4_MessageInfo_get_length(msg) == 14) {
        unsigned freq = vm_counter_frequency();
        if (freq) {
          unsigned long long elapsed=(ticks64()-profile_ticks)/freq;
          if (elapsed <= 0xffffffffu-profile_epoch) { result=profile_epoch+(unsigned)elapsed; error=0; }
        }
      } else if (badge == RADIO && key == 0x405c && op == GET &&
          seL4_MessageInfo_get_length(msg) == 14) {
        unsigned words[4];
        if (ellis_random(words)) {
          for (unsigned i=0;i<4;i++) seL4_SetMR(4+i,words[i]);
          result = 16;
          error = 0;
        }
      } else if (badge == RADIO && key == 0x4063 && op == GET &&
                 seL4_MessageInfo_get_length(msg) == 14) {
        // RADIO_STATION_ADDRESS: the serial number's hash the loader left
        // (boot/loader/loader.c serial_handoff), for a Wi-Fi address that is
        // the same at every boot. OFFLINE without one.
        volatile unsigned *sn = (volatile unsigned *)0x09f00000 + 0xfff50 / 4;
        if (sn[0] == 0x534e0001u) {
          seL4_SetMR(4, sn[1]);
          seL4_SetMR(5, sn[2]);
          result = 8;
          error = 0;
        }
      } else if (badge == RADIO && key == 0x4058 && val <= 2 && seL4_MessageInfo_get_length(msg) == 14 && (op == GET || op == EXECUTE)) {
        wifi_memory_policy = wifi_memory_request(op == EXECUTE, val);
        if (op == EXECUTE) wifi_memory_prepared = wifi_memory_policy == 1;
        result = wifi_memory_policy;
        error = 0;
      } else if (badge == RADIO && op == EXECUTE && (key == 0x4059 || key == 0x405a || key == 0x405b || key == 0x4054)) {
        unsigned seen = 0, chip = 0, clock = 0, mailbox = 0;
        if (key == 0x405b) {
          result = 2;
          if (conn_saved.powered && conn_saved.remapped && !conn_saved.live) {
            volatile unsigned *reset = (void *)0x09703018;
            // The shared bus gate and reset controller stay with the supervisor.
            write_board((void *)0x09701084, 1u << 31);
            write_board(reset, 0x88000000u | (*reset & 0x00ffefffu));
            conn_saved.live = true;
            result = 1;
          }
        } else if (key == 0x405a) {
          // Validate hardware before touching the gated ROM or chip-ID registers.
          result = 2;
          if (conn_saved.powered && !conn_saved.live && !conn_saved.remapped) {
            seen = conn_ack((void *)0x09700000);
            if (seen == 3) {
              clock = *(volatile unsigned *)0x09704000;
              result = 8;
              if ((clock & 0x70000) == 0x30000) {
                chip = *(volatile unsigned *)0x09705010;
                result = chip == 0x10020300 ? prepare_conn_rom() : 9;
              }
            }
          }
        } else {
          result = radio_domain(&seen,&chip,&clock,&mailbox,key == 0x4054);
        }
        seL4_SetMR(6,mailbox);
        for (unsigned i=0;i<7;i++) seL4_SetMR(7+i,conn_diagnostic[i]);
        seL4_SetMR(4,chip);
        seL4_SetMR(5,clock);
        seL4_SetMR(3, seen);
        error = 0;
      } else
#endif
      if (badge == PACKAGES && op == EXECUTE && key == 17 && (val == OTA_CHECK || val == OTA_APPLY || val == OTA_BACK)) {
        // A full-system update (ota_request): the version, or the refusal in
        // its place; then this system's version, the image's sectors and the key ID.
        unsigned why = 0, sectors = 0, signer = 0;
        result = val == OTA_BACK ? ota_back(&why) : ota_request(val == OTA_APPLY, &why, &sectors, &signer);
        error = result ? 0 : 2;
        if (!result) result = why;
        for (unsigned i = 0; i < 14; i++) seL4_SetMR(i, 0);
        seL4_SetMR(3, ota_system_version());
        seL4_SetMR(4, sectors);
        seL4_SetMR(5, signer);
      } else
      if (badge == PACKAGES && op == EXECUTE && (key == 17 || key == 18)) {
        if (val != USB_DIAG && update_catalog(val, key == 18))
          break;
      } else if (badge == PACKAGES && op == GET && key == 16) {
        error = 0;
        if (valid_inbox()) {
          result = inbox->id;
          reply_title(inbox);
        }
      } else if (badge == PACKAGES && op == GET && key == INVENTORY) {
        error = 0;
        for (unsigned id = 1; id < COUNT; id++)
          if (id != PACKAGES && procs[id].package)
            result |= 1u << id;
        if (procs[AUDIO].package)
          result |= 1u << AUDIO;
        if (procs[OPEN_RT].package)
          result |= 1u << OPEN_RT;
        if (procs[CAMERA].package)
          result |= 1u << CAMERA;
        if (procs[SENTINEL].package)
          result |= 1u << SENTINEL;
        if (procs[PROCMGR].package)
          result |= 1u << PROCMGR;
        // Runtime serves Storage's lane to the bridge, not the Open Runtime, when it runs.
        if (files_run())
          result |= 1u << FILES;
        if (procs[FINGERPRINT].package)
          result |= 1u << FINGERPRINT;
      } else if (badge == PACKAGES && op == GET && key == 9 && val < COUNT) {
        error = 0;
        if (procs[val].package && val != PACKAGES) {
          result = val;
          reply_title(procs[val].package);
        }
      } else if (badge == RUNTIME && seL4_MessageInfo_get_length(msg) == 14) {
        if (op == EXECUTE && key == OPEN &&
            (val == LAUNCHER || (val < COUNT && (val == WATCH || val >= WIFI) &&
                                 procs[val].package))) {
          start(val);
          error = 0;
        } else if (op == EXECUTE && key == QUIT && val < COUNT &&
                   (val == WATCH || val >= WIFI) && procs[val].package) {
          quit_app(val);
          error = 0;
        }
      }
      seL4_SetMR(0, error);
      seL4_SetMR(2, result);
      IPC_REPLY(root_reply, seL4_MessageInfo_new(0, 0, 0, 14));
    }

#ifdef VIOLET_MOTO
    if (conn_saved.powered) {
      unsigned seen,chip,clock,mailbox;
      radio_domain(&seen,&chip,&clock,&mailbox,true);
    }
#endif
    dismantle();
  }
}
#ifdef VIOLET_TEST_ISOLATION
#if VM_AARCH64
const unsigned probe_image[] = {0xf9400001, 0x14000000}; // ldr x1, [x0]; b .
#else
const unsigned probe_image[] = {0xe5900000, 0xeafffffe};
#endif
#endif
