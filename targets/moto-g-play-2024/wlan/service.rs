#[path = "meter.rs"]
mod meter;
#[path = "scan.rs"]
mod scan;
#[path = "../../moto-g-pure/station.rs"]
mod station;

use crate::protocol::*;
use core::{ptr::addr_of_mut, slice};
use scan::passive_scan::AccessPoint;
use scan::Results;
use scan::{scan_entry, select};
// station.rs uses the same scanner's AccessPoint type.
use scan::passive_scan;

const SOCKETS: *mut u8 = 0x0b00_0000 as *mut u8;
static mut RESULTS: Results = unsafe { core::mem::zeroed() };
static mut PREVIOUS: [scan::ScanIdentity; 64] = unsafe { core::mem::zeroed() };
static mut PREVIOUS_COUNT: usize = 0;
static mut SELECTED: AccessPoint = unsafe { core::mem::zeroed() };

extern "C" {
    fn fg_platform_init() -> i32;
    fn fg_driver_available() -> i32;
    fn fg_driver_start() -> i32;
    fn fg_driver_poll();
    fn fg_location_query(owner: u32, out: *mut u8) -> i32;
    fn fg_driver_rx_ready() -> i32;
    fn fg_driver_scan_started() -> i32;
    fn fg_driver_scan(start: i32) -> i32;
    fn fg_driver_join(pmk: *const u8, open: u32) -> i32;
    fn fg_driver_link() -> i32;
    fn fg_driver_leave_step() -> i32;
    fn fg_driver_mac(mac: *mut u8);
    fn fg_radio_stage(stage: u32);
    fn fg_wifi_signal(channel: u32, rssi: i32);
    fn ipc_try_receive(slot: u32, message: *mut Message) -> u32;
    fn open_sockets_poll(base: *mut u8, online: u32);
    fn station_net_begin_join(mac: *const u8) -> i32;
    fn station_net_join_step() -> i32;
    fn station_net_close();
    fn fg_wifi_counts(rekeys: *mut u32, reason: *mut u32) -> u32;
    fn fg_wifi_event(code: u32, detail: u32);
    fn station_net_has_address() -> i32;
    fn station_net_poll();
    // Frames the last station_net_poll took (ip/client.c).
    fn station_net_frames() -> u32;
    fn yield_cpu();
    fn station_net_uuid(out: *mut u8) -> i32;
    fn fg_cell_qmi_poll();
    fn fg_cell_bearer_generation() -> u32;
    fn fg_cell_qmi_status(out: *mut FgCellQmiStatus) -> i32;
    fn fg_cell_set_enabled(en: i32);
    fn fg_cell_set_apn(apn: *const u8, ip_family: i32);
    fn fg_cell_set_pin(pin: *const u8);
    fn fg_cell_ipa_poll();
    fn fg_cell_ipa_ready() -> i32;
    fn fg_cell_ipa_tx_batch(begin: i32);
    fn fg_cell_ipa_tx_pending() -> i32;
    fn fg_cell_qmap_tx(mux_id: u8, ip_pkt: *const u8, len: u16) -> i32;
    fn cell_netif_set_io(
        tx_fn: Option<unsafe extern "C" fn(u8, *const u8, u16) -> i32>,
        rx_pop_fn: Option<unsafe extern "C" fn(*mut u8, *mut u8, u16, *mut u16) -> i32>,
        ready_fn: Option<unsafe extern "C" fn() -> i32>,
    );
    fn cell_netif_apply_config(cfg: *const CellBearerCfg) -> i32;
    fn cell_netif_close();
    fn cell_netif_sync_route(wifi_online: i32, wifi_hosting: i32) -> i32;
    fn cell_netif_poll();
    fn cell_netif_is_online() -> i32;
    fn cell_netif_is_default() -> i32;
    fn cell_netif_clat_active() -> i32;
    fn cell_netif_rx_frames() -> u32;
    fn cell_netif_tx_frames() -> u32;
    fn open_sockets_active() -> u32;
    fn cell_netif_active_ipv4_host() -> u32;
    fn cell_netif_get_clat_cfg(out: *mut Clat464Cfg);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FgCellQmiStatus {
    state: u8,
    sim_state: u8,
    dms_mode: u8,
    probe_only: u8,
    enabled: u8,
    nas_registered: u8,
    ps_attached: u8,
    roaming: u8,
    rat: u8,
    signal_bars: u8,
    wds_up: u8,
    mux_id: u8,
    ip_family: u8,
    ipv6_prefix_len: u8,
    pco_nat64_valid: u8,
    mnc_len: u8,
    mtu: u16,
    last_wds_err: u16,
    rssi_dbm: i16,
    rsrp_dbm: i16,
    rsrq_db: i8,
    pin_retries: i8,
    snr_tenth_db: i16,
    ipv4_addr: u32,
    ipv4_gw: u32,
    ipv4_dns1: u32,
    ipv4_dns2: u32,
    ipv6_addr: [u8; 16],
    ipv6_gw: [u8; 16],
    ipv6_dns1: [u8; 16],
    ipv6_dns2: [u8; 16],
    pco_nat64_prefix: [u8; 12],
    imei: [u8; 16],
    iccid: [u8; 24],
    imsi: [u8; 16],
    mcc: [u8; 4],
    mnc: [u8; 4],
    operator_name: [u8; 32],
    apn: [u8; 64],
    imei_valid: u8,
    iccid_valid: u8,
    imsi_valid: u8,
    slot_present: u8,
    pdc_configs_seen: u16,
    pdc_selected_ok: u8,
    pdc_tmo_matched: u8,
    pdc_selected_label: [u8; 32],
    qmi_tx_count: u32,
    qmi_rx_count: u32,
    qmi_err_count: u32,
    lte_band: u16,
    lte_qmi_band: u16,
    lte_earfcn: u32,
    lte_dl_bw_tenths: u8,
    rf_band_valid: u8,
    chan_rate_valid: u8,
    card_known: u8,
    wds_cur_tx_bps: u32,
    wds_cur_rx_bps: u32,
    wds_max_tx_bps: u32,
    wds_max_rx_bps: u32,
}

const _: () = assert!(core::mem::size_of::<FgCellQmiStatus>() == 360);

#[repr(C)]
#[derive(Clone, Copy)]
struct CellBearerCfg {
    wds_up: u8,
    mux_id: u8,
    has_v4: u8,
    has_v6: u8,
    v6_prefix_len: u8,
    pco_nat64_valid: u8,
    pco_nat64_prefix_len: u8,
    pad0: u8,
    mtu: u16,
    pad1: u16,
    v4_addr_host: u32,
    v4_mask_host: u32,
    v4_gw_host: u32,
    v4_dns1_host: u32,
    v4_dns2_host: u32,
    v6_addr: [u8; 16],
    v6_gw: [u8; 16],
    v6_dns1: [u8; 16],
    v6_dns2: [u8; 16],
    pco_nat64_prefix: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Clat464Cfg {
    active: u8,
    prefix_len: u8,
    shared_src_v6: u8,
    pad0: u8,
    nat64_prefix: [u8; 16],
    src_v6: [u8; 16],
    src_v4_be: u32,
    mtu: u16,
    pad1: u16,
}

fn c_zero_init<T>() -> T {
    unsafe { core::mem::zeroed() }
}

fn bearer_from_qmi(st: &FgCellQmiStatus) -> CellBearerCfg {
    let mut cfg: CellBearerCfg = c_zero_init();
    cfg.wds_up = st.wds_up;
    cfg.mux_id = if st.mux_id != 0 { st.mux_id } else { 1 };
    cfg.has_v4 = ((st.wds_up & 1) != 0 && st.ipv4_addr != 0) as u8;
    cfg.has_v6 = ((st.wds_up & 2) != 0 && st.ipv6_addr != [0; 16]) as u8;
    cfg.v6_prefix_len = if st.ipv6_prefix_len != 0 { st.ipv6_prefix_len } else { 64 };
    cfg.pco_nat64_valid = st.pco_nat64_valid;
    cfg.pco_nat64_prefix_len = 96;
    cfg.mtu = st.mtu;
    cfg.v4_addr_host = st.ipv4_addr;
    cfg.v4_gw_host = st.ipv4_gw;
    cfg.v4_dns1_host = st.ipv4_dns1;
    cfg.v4_dns2_host = st.ipv4_dns2;
    cfg.v6_addr = st.ipv6_addr;
    cfg.v6_gw = st.ipv6_gw;
    cfg.v6_dns1 = st.ipv6_dns1;
    cfg.v6_dns2 = st.ipv6_dns2;
    cfg.pco_nat64_prefix[..12].copy_from_slice(&st.pco_nat64_prefix);
    cfg
}

// The Radio process serves IPC and invokes the firmware driver on one thread.
// Only the callbacks below borrow mutable scan state.
#[no_mangle]
unsafe extern "C" fn fogona_station_beacon(data: *const u8, count: usize, rssi: i32, active: *const [u8; 6]) {
    if (36..=768).contains(&count) {
        (*addr_of_mut!(RESULTS)).frame_with_signal(slice::from_raw_parts(data, count), rssi as i8, active.as_ref().copied());
    }
}

// Snapshot exactly the bounded scan table that supplies Settings' network list.
#[no_mangle]
unsafe extern "C" fn fg_station_scan_result_count() -> u8 {
    (*addr_of_mut!(RESULTS)).ap_count as u8
}

#[no_mangle]
unsafe extern "C" fn fg_station_clear() {
    let results = &mut *addr_of_mut!(RESULTS);
    PREVIOUS_COUNT = results.ap_count;
    for (slot, ap) in (*addr_of_mut!(PREVIOUS)).iter_mut().zip(&results.aps[..results.ap_count]) {
        *slot = scan::ScanIdentity::from_ap(ap);
    }
    results.clear();
}

#[no_mangle]
unsafe extern "C" fn fg_station_pick(bssid: *mut u8, mhz: *mut u32, ssid: *mut u8) -> u32 {
    let ap = &*addr_of_mut!(SELECTED);
    let Some(frequency) = scan::frequency(ap) else { return 0 };
    core::ptr::copy_nonoverlapping(ap.bssid.as_ptr(), bssid, ap.bssid.len());
    core::ptr::copy_nonoverlapping(ap.ssid.as_ptr(), ssid, ap.ssid_len);
    *mhz = frequency;
    ap.ssid_len as u32
}

#[no_mangle]
unsafe extern "C" fn fg_station_security(rsn: *mut u8, rsnxe: *mut u8, ext_len: *mut u32) -> u32 {
    let ap = &*addr_of_mut!(SELECTED);
    core::ptr::copy_nonoverlapping(ap.rsne.as_ptr(), rsn, ap.rsne_len);
    core::ptr::copy_nonoverlapping(ap.rsnxe.as_ptr(), rsnxe, ap.rsnxe_len);
    *ext_len = ap.rsnxe_len as u32;
    ap.rsne_len as u32
}

struct ActiveKey([u8; 32]);

impl Drop for ActiveKey {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
    }
}

// fogona-station-wire.inc's frame buffer (STATION_REQUEST_MAX), which it
// stages in a 256-byte DMA slot.
const _: () = assert!(station::REQUEST_MAX == 192 && station::REQUEST_MAX <= 256);

#[no_mangle]
unsafe extern "C" fn fogona_station_request(
    mac: *const [u8; 6],
    associate: u32,
    out: *mut [u8; station::REQUEST_MAX],
) -> usize {
    // WMI configures this peer for legacy rates and non-QoS data.
    let mut ap = *addr_of_mut!(SELECTED);
    ap.wmm = false;
    station::request(&ap, *mac, associate != 0, &mut *out)
}

#[no_mangle]
unsafe extern "C" fn fogona_station_response(
    data: *const u8,
    count: usize,
    mac: *const [u8; 6],
    associate: u32,
) -> u32 {
    match station::response(
        slice::from_raw_parts(data, count),
        &*addr_of_mut!(SELECTED),
        *mac,
        associate != 0,
    ) {
        Some(Ok(aid)) => 1 + u32::from(aid),
        Some(Err(_)) => u32::MAX,
        None => 0,
    }
}

#[no_mangle]
unsafe extern "C" fn fogona_station_rates(out: *mut u8) -> usize {
    let ap = &*addr_of_mut!(SELECTED);
    core::ptr::copy_nonoverlapping(ap.rates.as_ptr(), out, ap.rate_count);
    ap.rate_count
}

#[no_mangle]
extern "C" fn radio_unix_time() -> u32 {
    let r = Message::new(GET, 0x405e, 0).call(7);
    if r.op == OK {
        r.value
    } else {
        0
    }
}

fn join_error(op: u32, reason: u32) -> Message {
    let mut reply = Message::error(op);
    reply.value = reason;
    reply
}

fn elapsed(start: u32, now: u32, ms: u32) -> bool {
    now.wrapping_sub(start) >= ms * unsafe { ticks_per_ms }
}

struct Profile {
    id: u32,
    ap: AccessPoint,
    key: ActiveKey,
}

enum Purpose {
    Switch { previous: Option<Profile>, attempts: u8 },
    Rollback(Message),
    Recover(usize),
}

enum Phase { Drain, Link, Address }

enum Operation {
    Leave,
    Scan { started: bool, scanning: bool },
    Join { profile: Profile, purpose: Purpose, phase: Phase },
}

struct Job { op: Operation, since: u32 }

struct Radio {
    available: bool,
    enabled: bool,
    connected: u32,
    key: Option<ActiveKey>,
    recovery: Option<(Profile, usize, u32)>,
    draining: bool,
    job: Option<Job>,
    token: u32,
    waiting: bool,
    result: Option<Message>,
    cell_gen: u32,
}

impl Radio {
    // Preserve the last measured signal for the active radio if a later scan
    // omits it. Publish exactly the same sample to Settings and USB.
    fn publish_signal(&self) -> (u8, i8) {
        let sample = if self.connected == 0 {
            (0, 0)
        } else {
            let ap = unsafe { &mut *addr_of_mut!(SELECTED) };
            let results = unsafe { &*addr_of_mut!(RESULTS) };
            if let Some(row) = results.aps[..results.ap_count].iter().find(|row| row.bssid == ap.bssid && row.rssi < 0) {
                ap.rssi = row.rssi;
            }
            (ap.channel, ap.rssi)
        };
        unsafe { fg_wifi_signal(u32::from(sample.0), i32::from(sample.1)); }
        sample
    }

    fn sync_transport_available(&mut self, transport_up: bool) -> bool {
        let was_available = self.available;
        self.available = transport_up;
        if was_available && !self.available {
            self.recovery = None;
            if self.connected != 0 {
                self.close_link();
            } else {
                unsafe { fg_radio_stage(1) };
            }
            unsafe {
                if cell_netif_is_online() != 0 {
                    cell_netif_close();
                    cell_netif_sync_route(0, 0);
                }
            }
        }
        was_available && !self.available
    }

    fn close_link(&mut self) {
        self.connected = 0;
        self.publish_signal();
        self.key = None;
        self.draining = true;
        unsafe {
            station_net_close();
            cell_netif_sync_route(0, 0);
            let cell_up = (self.available && cell_netif_is_online() != 0) as u32;
            open_sockets_poll(SOCKETS, cell_up);
            fg_radio_stage(if self.available { 2 } else { 1 });
        }
    }

    fn sync_cellular(&mut self) {
        unsafe {
            if let Some(mode) = meter::transition() { fg_cell_set_enabled(mode); }
            fg_cell_qmi_poll();
            let gen = fg_cell_bearer_generation();
            let mut st: FgCellQmiStatus = c_zero_init();
            let have_st = fg_cell_qmi_status(&mut st) != 0;
            if have_st && meter::stop_if_full(st.enabled == 1) {
                fg_cell_set_enabled(0);
                cell_netif_close();
                cell_netif_sync_route((self.connected != 0 && station_net_has_address() != 0) as i32, 0);
                return;
            }
            if !self.available || (have_st && st.state == 6) {
                if cell_netif_is_online() != 0 {
                    cell_netif_close();
                }
                self.cell_gen = gen;
            } else if gen != self.cell_gen {
                if have_st {
                    let cfg = bearer_from_qmi(&st);
                    cell_netif_apply_config(&cfg);
                    self.cell_gen = gen;
                }
            }
            if self.connected == 0 && cell_netif_is_online() != 0 {
                cell_netif_poll();
            }
            let wifi_up = (self.connected != 0 && station_net_has_address() != 0) as i32;
            cell_netif_sync_route(wifi_up, 0);
        }
    }

    fn handle_cellular(&mut self, m: &Message) -> Message {
        let mut st: FgCellQmiStatus = c_zero_init();
        if unsafe { fg_cell_qmi_status(&mut st) } == 0 {
            return Message::error(OFFLINE);
        }
        if m.op == EXECUTE {
            match m.value {
                CELL_CMD_METER => return meter::command(m),
                CELL_CMD_SET_ENABLED if m.arg <= 2 => {
                    unsafe { fg_cell_set_enabled(meter::enable(m.arg) as i32) };
                    self.sync_cellular();
                    return Message::result(m.arg);
                }
                CELL_CMD_SET_APN => {
                    let text = m.text();
                    let n = text.iter().position(|&b| b == 0).unwrap_or(text.len()).min(39);
                    let mut apn = [0u8; 40];
                    apn[..n].copy_from_slice(&text[..n]);
                    let fam = match m.arg { 4 => 4, 6 => 6, 46 => 46, _ => 46 };
                    unsafe { fg_cell_set_apn(apn.as_ptr(), fam) };
                    self.sync_cellular();
                    return Message::result(fam as u32);
                }
                CELL_CMD_SET_PIN => {
                    let mut pin = [0u8; 16];
                    pin.copy_from_slice(&m.data[..16]);
                    pin[15] = 0;
                    unsafe { fg_cell_set_pin(pin.as_ptr()) };
                    return Message::result(1);
                }
                _ => return Message::error(INVALID),
            }
        }
        match m.value {
            0 => {
                let fam_bits = match st.ip_family { 4 => 1u32, 6 => 2, 46 => 3, _ => 0 };
                let clat = unsafe { cell_netif_clat_active() != 0 };
                let cell_def = unsafe { cell_netif_is_default() != 0 };
                let v4_active = unsafe { cell_netif_active_ipv4_host() };
                let flags = u32::from(st.sim_state & 0xf)
                    | (u32::from(st.signal_bars.min(4)) << 4)
                    | CELL_FLAG_AVAILABLE
                    | if st.enabled == 1 { CELL_FLAG_ENABLED } else { 0 }
                    | if st.nas_registered == 1 { CELL_FLAG_NAS_REG } else { 0 }
                    | if st.ps_attached != 0 { CELL_FLAG_PS } else { 0 }
                    | if st.wds_up & 1 != 0 { CELL_FLAG_WDS_V4 } else { 0 }
                    | if st.wds_up & 2 != 0 { CELL_FLAG_WDS_V6 } else { 0 }
                    | if clat { CELL_FLAG_CLAT } else { 0 }
                    | if cell_def { CELL_FLAG_DEFAULT } else { 0 }
                    | if st.probe_only != 0 || st.enabled == 2 { CELL_FLAG_PROBE_ONLY } else { 0 }
                    | (fam_bits << 16)
                    | (u32::from(st.state & 0xf) << 18)
                    | (u32::from(st.rat & 0xf) << 22)
                    | if st.roaming != 0 { 1 << 26 } else { 0 }
                    | if st.slot_present != 0 { 1 << 27 } else { 0 }
                    | if st.card_known != 0 { CELL_FLAG_SIM_KNOWN } else { 0 };
                let mut r = Message::result(flags);
                r.arg = u32::from(st.rsrp_dbm as u16) | (u32::from(st.mtu) << 16);
                r.data[0..3].copy_from_slice(&st.mcc[0..3]);
                r.data[3] = st.mnc_len;
                r.data[4..7].copy_from_slice(&st.mnc[0..3]);
                r.data[7] = st.nas_registered;
                r.data[8..32].copy_from_slice(&st.operator_name[0..24]);
                let ip4 = if v4_active != 0 { v4_active } else { st.ipv4_addr };
                r.tail[0..4].copy_from_slice(&ip4.to_le_bytes());
                r.tail[4..6].copy_from_slice(&st.rssi_dbm.to_le_bytes());
                r.tail[6..8].copy_from_slice(&st.last_wds_err.to_le_bytes());
                r
            }
            1 => {
                let mut r = Message::result(
                    u32::from(st.dms_mode) | (u32::from(st.pin_retries as u8) << 8),
                );
                r.arg = u32::from(st.pdc_configs_seen)
                    | (u32::from(st.pdc_selected_ok) << 16)
                    | (u32::from(st.pdc_tmo_matched) << 17);
                r.data.copy_from_slice(&st.apn[0..32]);
                r.tail.copy_from_slice(&st.apn[32..40]);
                r
            }
            2 => {
                let v = u32::from(st.iccid_valid & 1)
                    | (u32::from(st.imsi_valid & 1) << 1)
                    | (u32::from(st.imei_valid & 1) << 2)
                    | (u32::from(st.sim_state) << 8);
                let mut r = Message::result(v);
                r.data[0..24].copy_from_slice(&st.iccid);
                r.data[24..32].copy_from_slice(&st.imsi[0..8]);
                r.tail.copy_from_slice(&st.imsi[8..16]);
                r
            }
            3 => {
                let clat = unsafe { cell_netif_clat_active() != 0 };
                let v = u32::from(st.wds_up)
                    | (u32::from(st.ipv6_prefix_len) << 8)
                    | (u32::from(clat as u8) << 16)
                    | (u32::from(st.pco_nat64_valid & 1) << 17);
                let mut r = Message::result(v).with_arg(st.ipv4_dns1);
                r.data[0..16].copy_from_slice(&st.ipv6_addr);
                r.data[16..32].copy_from_slice(&st.ipv6_dns1);
                r.tail[0..4].copy_from_slice(&st.ipv4_gw.to_le_bytes());
                r.tail[4..8].copy_from_slice(&st.ipv4_dns2.to_le_bytes());
                r
            }
            4 => {
                let mut clat: Clat464Cfg = c_zero_init();
                unsafe { cell_netif_get_clat_cfg(&mut clat) };
                let v = u32::from(clat.active)
                    | (u32::from(clat.prefix_len) << 8)
                    | (u32::from(clat.shared_src_v6) << 16);
                let mut r = Message::result(v).with_arg(clat.src_v4_be);
                if clat.active != 0 {
                    r.data[0..16].copy_from_slice(&clat.nat64_prefix);
                } else {
                    r.data[0..12].copy_from_slice(&st.pco_nat64_prefix);
                }
                r.data[16..32].copy_from_slice(&clat.src_v6);
                r.tail.copy_from_slice(&st.operator_name[24..32]);
                r
            }
            _ => Message::error(INVALID),
        }
    }

    fn active_profile(&mut self) -> Option<Profile> {
        self.key.take().map(|key| Profile {
            id: self.connected, ap: unsafe { *addr_of_mut!(SELECTED) }, key,
        })
    }

    fn lost_link(&mut self, now: u32) {
        self.recovery = self.active_profile().map(|profile| (profile, 0, now));
        self.close_link();
    }

    fn schedule(&mut self, op: Operation, now: u32) {
        self.job = Some(Job { op, since: now });
    }

    fn start(&mut self, op: Operation) -> Message {
        self.token = self.token.wrapping_add(1).max(1);
        self.waiting = true;
        self.result = None;
        self.schedule(op, unsafe { ticks() });
        Message::new(RADIO_PENDING, 0, self.token)
    }

    fn finish(&mut self, reply: Message) {
        if self.waiting { self.result = Some(reply); }
    }

    fn preempt_recovery(&mut self) {
        if !matches!(&self.job, Some(Job { op: Operation::Join { purpose: Purpose::Recover(_), .. }, .. })) { return; }
        if let Some(Job { op: Operation::Join { profile, purpose: Purpose::Recover(n), .. }, .. }) = self.job.take() {
            self.recovery = Some((profile, n, unsafe { ticks() }));
            self.close_link();
        }
    }

    fn join(&mut self, id: u32, pmk: &[u8; 32]) -> Message {
        let (results, previous) = unsafe { (&*addr_of_mut!(RESULTS), &(&*addr_of_mut!(PREVIOUS))[..PREVIOUS_COUNT]) };
        let Some((ap, id)) = select(results, previous, id) else { return join_error(OFFLINE, JOIN_NOT_FOUND) };
        if ap.open != (*pmk == [0; 32]) { return join_error(INVALID, JOIN_NO_KEY); }
        self.preempt_recovery();
        let previous = self.active_profile().or_else(|| self.recovery.take().map(|r| r.0));
        self.close_link();
        self.start(Operation::Join {
            profile: Profile { id, ap, key: ActiveKey(*pmk) },
            purpose: Purpose::Switch { previous, attempts: 1 }, phase: Phase::Drain,
        })
    }

    fn retry_recovery(&mut self, mut profile: Profile, attempt: usize, now: u32) {
        let results = unsafe { &*addr_of_mut!(RESULTS) };
        if let Some(ap) = scan::relink_candidate(results, &profile.ap) { profile.ap = ap; }
        self.recovery = Some((profile, attempt, now));
    }

    fn failed_attempt(&mut self, mut profile: Profile, purpose: Purpose, code: u32, now: u32) {
        self.close_link();
        let error = join_error(OFFLINE, code);
        let results = unsafe { &*addr_of_mut!(RESULTS) };
        match purpose {
            Purpose::Switch { previous, attempts } => {
                if attempts < 3 && matches!(code, JOIN_NO_ANSWER | JOIN_HANDSHAKE_TIMEOUT | JOIN_NO_ADDRESS) {
                    if let Some(ap) = scan::next_candidate(results, &profile.ap, Some(&profile.ap)) {
                        profile.ap = ap;
                        self.schedule(Operation::Join { profile, purpose: Purpose::Switch { previous, attempts: attempts + 1 }, phase: Phase::Drain }, now);
                        return;
                    }
                }
                if let Some(profile) = previous {
                    self.schedule(Operation::Join { profile, purpose: Purpose::Rollback(error), phase: Phase::Drain }, now);
                } else { self.finish(error); }
            }
            Purpose::Rollback(original) => {
                // The saved AP may have moved or stopped answering during the switch.
                // Return the target's error now and give its old network the remaining
                // two ordinary recovery attempts. An explicit leave still cancels them.
                if code != JOIN_AUTH { self.retry_recovery(profile, 1, now); }
                self.finish(original);
            }
            Purpose::Recover(n) if n < 2 && code != JOIN_AUTH => {
                self.retry_recovery(profile, n + 1, now);
            }
            Purpose::Recover(_) => {}
        }
    }

    fn advance(&mut self, now: u32) {
        if self.draining {
            let step = unsafe { fg_driver_leave_step() };
            self.draining = self.available && step != 1;
        }
        if !self.available {
            self.recovery = None;
            if self.connected != 0 {
                self.close_link();
            }
        }
        if self.job.is_none() && !self.waiting && !self.draining && self.available {
            if let Some((_, n, since)) = &self.recovery {
                if elapsed(*since, now, [500, 2000, 4000][*n]) {
                    let (profile, n, _) = self.recovery.take().unwrap();
                    self.schedule(Operation::Join { profile, purpose: Purpose::Recover(n), phase: Phase::Drain }, now);
                }
            }
        }
        let Some(Job { op, mut since }) = self.job.take() else { return };
        let next = match op {
            Operation::Leave => {
                if !self.draining { return self.finish(Message::result(0)); }
                if elapsed(since, now, 2000) { return self.finish(Message::error(OFFLINE)); }
                Operation::Leave
            }
            Operation::Scan { mut started, mut scanning } => {
                if !self.draining {
                    let status = unsafe { fg_driver_scan((!started) as i32) };
                    started = true;
                    if status == 1 {
                        self.publish_signal();
                        return self.finish(Message::result(1));
                    }
                    if status < 0 { return self.finish(Message::error(OFFLINE)); }
                    if !scanning && unsafe { fg_driver_scan_started() } != 0 {
                        scanning = true;
                        since = now;
                    }
                }
                if !self.available || elapsed(since, now, if scanning { 12000 } else { 24000 }) {
                    return self.finish(Message::error(OFFLINE));
                }
                Operation::Scan { started, scanning }
            }
            Operation::Join { mut profile, purpose, phase } => {
                let phase = match phase {
                    Phase::Drain if self.draining => {
                        if elapsed(since, now, 2000) {
                            // Firmware still owns the previous buffers. Preserve the known-good
                            // profile and spend no association attempts until STOPPED arrives.
                            let error = match purpose {
                                Purpose::Switch { previous, .. } => {
                                    self.recovery = previous.map(|p| (p, 0, now));
                                    join_error(OFFLINE, JOIN_NO_ANSWER)
                                }
                                Purpose::Rollback(error) => {
                                    self.recovery = Some((profile, 0, now));
                                    error
                                }
                                Purpose::Recover(attempt) => {
                                    self.recovery = Some((profile, attempt, now));
                                    return;
                                }
                            };
                            return self.finish(error);
                        }
                        Phase::Drain
                    }
                    Phase::Drain => {
                        profile.ap.mfp = 0;
                        unsafe { *addr_of_mut!(SELECTED) = profile.ap; }
                        if unsafe { fg_driver_join(profile.key.0.as_ptr(), profile.ap.open as u32) } == 0 {
                            return self.failed_attempt(profile, purpose, JOIN_NO_ANSWER, now);
                        }
                        unsafe { fg_radio_stage(4); }
                        since = now;
                        Phase::Link
                    }
                    Phase::Link => {
                        let link = unsafe { fg_driver_link() };
                        if link == 1 {
                            let mut mac = [0; 6];
                            unsafe { fg_radio_stage(5); fg_driver_mac(mac.as_mut_ptr()); }
                            if unsafe { station_net_begin_join(mac.as_ptr()) } == 0 {
                                unsafe { fg_wifi_event(8, 0); }
                                return self.failed_attempt(profile, purpose, JOIN_NO_ADDRESS, now);
                            }
                            since = now;
                            Phase::Address
                        } else if link < 0 || elapsed(since, now, 16000) {
                            if link == -3 { unsafe { fg_wifi_event(6, 0); } }
                            let code = match link { -3 => JOIN_AUTH, -1 => JOIN_NO_ANSWER, _ => JOIN_HANDSHAKE_TIMEOUT };
                            return self.failed_attempt(profile, purpose, code, now);
                        } else { Phase::Link }
                    }
                    Phase::Address => {
                        let status = unsafe { station_net_join_step() };
                        // Polling DHCP can also process a link-loss event on the receive
                        // path. Only commit the target while the association is still up.
                        let link = unsafe { fg_driver_link() };
                        if link != 1 {
                            let code = match link {
                                -3 => { unsafe { fg_wifi_event(6, 0); } JOIN_AUTH }
                                -2 => JOIN_HANDSHAKE_TIMEOUT,
                                _ => JOIN_NO_ANSWER,
                            };
                            return self.failed_attempt(profile, purpose, code, now);
                        }
                        if status == 1 {
                            self.connected = profile.id;
                            self.key = Some(profile.key);
                            self.publish_signal();
                            unsafe {
                                cell_netif_sync_route(1, 0);
                                fg_wifi_event(7, 0);
                                fg_radio_stage(6);
                            }
                            let mut reply = Message::result(self.connected);
                            reply.data[0] = if profile.ap.open { 0 } else { 2 };
                            return self.finish(match purpose { Purpose::Rollback(original) => original, _ => reply });
                        }
                        if status < 0 || elapsed(since, now, 30000) {
                            unsafe { fg_wifi_event(8, 0); }
                            return self.failed_attempt(profile, purpose, JOIN_NO_ADDRESS, now);
                        }
                        Phase::Address
                    }
                };
                Operation::Join { profile, purpose, phase }
            }
        };
        self.schedule(next, since);
    }

    fn dispatch(&mut self, m: &Message) -> Message {
        if matches!(m.op, RADIO_PENDING | RADIO_CANCEL) {
            if !self.waiting || m.value != self.token { return Message::error(INVALID); }
            if let Some(reply) = self.result.take() {
                self.waiting = false;
                return reply;
            }
            if m.op == RADIO_CANCEL {
                if !matches!(&self.job, Some(Job { op: Operation::Join { .. }, .. })) {
                    return Message::error(INVALID);
                }
                if let Some(Job { op: Operation::Join { profile, purpose, .. }, .. }) = self.job.take() {
                    let now = unsafe { ticks() };
                    self.recovery = match purpose {
                        Purpose::Switch { previous, .. } => previous.map(|p| (p, 0, now)),
                        Purpose::Rollback(_) => Some((profile, 0, now)),
                        Purpose::Recover(attempt) => Some((profile, attempt, now)),
                    };
                }
                self.close_link();
                self.waiting = false;
                return Message::error(OFFLINE);
            }
            return Message::new(RADIO_PENDING, 0, self.token);
        }
        if m.op == EXECUTE && self.waiting { return Message::error(OFFLINE); }
        match (m.op, m.key) {
            (GET, LOCATION_FIX) => {
                let mut fix = Message::result(0);
                match unsafe { fg_location_query(m.value, fix.data.as_mut_ptr()) } {
                    1 => { fix.value = 1; fix },
                    0 => fix,
                    _ => Message::error(OFFLINE),
                }
            }
            (GET, RADIO) => {
                let mut r = Message::result((self.available && self.enabled) as u32);
                let label: &[u8] = match self.job.as_ref().map(|job| &job.op) {
                    _ if !self.available => b"MODEM UNAVAILABLE",
                    Some(Operation::Leave) => b"WIFI DISCONNECTING",
                    _ if !self.enabled => b"WIFI OFF",
                    Some(Operation::Scan { .. }) => b"WIFI SCANNING",
                    Some(Operation::Join { purpose: Purpose::Recover(_) | Purpose::Rollback(_), .. }) => b"WIFI RECONNECTING",
                    Some(Operation::Join { phase: Phase::Address, .. }) => b"WIFI ACQUIRING ADDRESS",
                    Some(Operation::Join { .. }) => b"WIFI CONNECTING",
                    None if self.draining => b"WIFI WAITING FOR FIRMWARE",
                    None if self.recovery.is_some() => b"WIFI RECONNECTING",
                    None if self.connected != 0 => b"WIFI CONNECTED",
                    None => b"WIFI IDLE",
                };
                r.put_text(label);
                r
            }
            (GET, PROFILE) => {
                let mut r = Message::result(self.connected).with_arg(self.enabled as u32 | PROFILE_SWITCH);
                let (channel, rssi) = self.publish_signal();
                r.data[0] = channel;
                r.data[1] = rssi as u8;
                r.data[2] = (self.recovery.is_some() || matches!(self.job.as_ref().map(|j| &j.op),
                    Some(Operation::Join { purpose: Purpose::Recover(_) | Purpose::Rollback(_), .. }))) as u8;
                r.data[3] = self.available as u8;
                let (mut rekeys, mut reason) = (0, 0);
                r.data[12] = unsafe { fg_wifi_counts(&mut rekeys, &mut reason) } as u8;
                r.data[4..8].copy_from_slice(&rekeys.to_le_bytes());
                r.data[8..12].copy_from_slice(&reason.to_le_bytes());
                r
            }
            (GET, NETWORK) => {
                Message::result((self.connected != 0) as u32).with_arg(self.enabled as u32)
            }
            (EXECUTE, RADIO | PROFILE) if m.value == 0 => {
                self.preempt_recovery();
                self.recovery = None;
                self.close_link();
                if m.key == RADIO { self.enabled = false; }
                self.start(Operation::Leave)
            }
            (EXECUTE, RADIO) if m.value == 1 && self.available => {
                self.preempt_recovery();
                self.enabled = true;
                self.start(Operation::Scan { started: false, scanning: false })
            }
            (GET, SCAN) if self.available && self.enabled => {
                let results = unsafe { &*addr_of_mut!(RESULTS) };
                scan_entry(results, m.value as usize)
            }
            (EXECUTE, PROFILE) if self.enabled && m.value == self.connected => {
                Message::result(self.connected)
            }
            (EXECUTE, PROFILE) if self.available && self.enabled => self.join(m.value, &m.data),
            (GET | EXECUTE, CELLULAR) => self.handle_cellular(m),
            (EXECUTE, RADIO_TEST) if self.connected != 0 || unsafe { cell_netif_is_online() != 0 } => {
                let mut uuid = [0; 36];
                if unsafe { station_net_uuid(uuid.as_mut_ptr()) } == 0 {
                    return Message::result(2);
                }
                let mut reply = Message::result(1);
                reply.put_text(&uuid);
                reply
            }
            _ => Message::error(OFFLINE),
        }
    }
}

struct ActiveBurstGate {
    active: bool,
    last_active: u32,
}

impl ActiveBurstGate {
    const fn new() -> Self {
        Self { active: false, last_active: 0 }
    }

    fn should_yield(&mut self, busy_now: bool, now: u32, grace_ticks: u32) -> bool {
        if busy_now {
            self.active = true;
            self.last_active = now;
            return true;
        }
        if self.active && now.wrapping_sub(self.last_active) < grace_ticks {
            return true;
        }
        self.active = false;
        false
    }
}

pub fn run() -> ! {
    let ready = unsafe { fg_platform_init() } != 0;
    unsafe {
        fg_radio_stage(1);
        cell_netif_set_io(
            Some(fg_cell_qmap_tx),
            None,
            Some(fg_cell_ipa_ready),
        );
    }
    let available = ready && unsafe { fg_driver_start() } != 0;
    if available {
        unsafe { fg_radio_stage(2) };
    }
    let mut state = Radio {
        available,
        enabled: available,
        connected: 0,
        key: None,
        recovery: None, draining: false, job: None, token: 0, waiting: false, result: None,
        cell_gen: 0,
    };
    let one_ms_ticks = unsafe { ticks_per_ms }.max(1);
    let burst_grace_ticks = one_ms_ticks.saturating_mul(3);
    let mut last_qmi_ticks = unsafe { ticks() };
    let mut burst_gate = ActiveBurstGate::new();
    loop {
        let now = unsafe { ticks() };
        let cell_online = unsafe {
            fg_driver_poll();
            state.sync_transport_available(available && fg_driver_available() != 0);
            if state.connected != 0 {
                if fg_driver_link() == 1 {
                    station_net_poll();
                    if station_net_has_address() == 0 {
                        state.lost_link(now);
                    }
                } else {
                    state.lost_link(now);
                }
            }
            let cell_up_before = cell_netif_is_online() != 0;
            if state.connected == 0
                && state.available
                && cell_up_before
                && fg_cell_ipa_ready() != 0
                && fg_cell_bearer_generation() == state.cell_gen
                && now.wrapping_sub(last_qmi_ticks) < one_ms_ticks
            {
                fg_cell_ipa_poll();
                cell_netif_poll();
            } else {
                state.sync_cellular();
                last_qmi_ticks = now;
            }
            state.advance(now);
            let cell_up = state.available && cell_netif_is_online() != 0;
            let online = state.available && (state.connected != 0 || cell_up);
            if cell_up {
                fg_cell_ipa_tx_batch(1);
            }
            open_sockets_poll(SOCKETS, online as u32);
            if cell_up {
                fg_cell_ipa_tx_batch(0);
            }
            cell_up
        };
        let mut request = Message::default();
        if unsafe { ipc_try_receive(SERVER, &mut request) } == 0 {
            let cell_rx = if cell_online { unsafe { cell_netif_rx_frames() } } else { 0 };
            let cell_tx = if cell_online { unsafe { cell_netif_tx_frames() } } else { 0 };
            let sock_act = unsafe { open_sockets_active() };
            if cell_tx != 0 {
                unsafe { fg_cell_ipa_poll() };
            }
            let busy_now = (state.connected != 0 && unsafe { station_net_frames() != 0 || fg_driver_rx_ready() != 0 })
                || cell_rx != 0
                || cell_tx != 0
                || sock_act != 0
                || (cell_online && unsafe { fg_cell_ipa_tx_pending() != 0 });
            // Keep polling across short active-traffic bursts (TX completions, 1 ms LTE TTIs,
            // and immediate app follow-ups) without burning CPU when idle.
            if burst_gate.should_yield(busy_now, unsafe { ticks() }, burst_grace_ticks) {
                unsafe { yield_cpu() };
            } else {
                unsafe { delay_ms(1) };
            }
        } else {
            let response = state.dispatch(&request);
            for byte in &mut request.data {
                unsafe { core::ptr::write_volatile(byte, 0) };
            }
            response.reply();
        }
    }
}
