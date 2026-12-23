//! Exercise the shipped Fogona dispatcher and transitions against a controllable
//! firmware/clock edge. No radio frames, devices or real profiles are involved.
#![allow(dead_code)]
#[path = "../../../runtime/protocol.rs"]
mod protocol;
#[path = "../../../runtime/router.rs"]
mod router;
include!("service.rs");

mod hardware {
    use super::*;
    use std::cell::RefCell;
    pub struct Fake {
        pub link: i32,
        pub dhcp: i32,
        pub scan: i32,
        pub scanning: bool,
        pub stopped: bool,
        pub attempts: Vec<u8>,
        pub stage: u32,
        pub signal: (u32, i32),
        pub gtk_install_seen: bool,
        pub now: u32,
        pub cell_qmi: FgCellQmiStatus,
        pub cell_online: bool,
        pub cell_default: bool,
        pub cell_clat: bool,
        pub cell_sync_calls: u32,
        pub cell_route_calls: Vec<i32>,
        pub sockets_online_calls: Vec<u32>,
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                link: 0, dhcp: 0, scan: 0, scanning: false, stopped: false,
                attempts: Vec::new(), stage: 0, signal: (0, 0), gtk_install_seen: false,
                now: 0, cell_qmi: c_zero_init(), cell_online: false, cell_default: false,
                cell_clat: false, cell_sync_calls: 0, cell_route_calls: Vec::new(),
                sockets_online_calls: Vec::new(),
            }
        }
    }
    thread_local! { static HW: RefCell<Fake> = RefCell::new(Fake::default()); }
    pub fn with<T>(f: impl FnOnce(&mut Fake) -> T) -> T {
        HW.with(|h| f(&mut h.borrow_mut()))
    }
    #[no_mangle]
    static ticks_per_ms: u32 = 1;
    #[no_mangle]
    extern "C" fn ticks() -> u32 {
        with(|h| h.now)
    }
    #[no_mangle]
    extern "C" fn fg_driver_leave_step() -> i32 {
        with(|h| h.stopped as i32)
    }
    #[no_mangle]
    unsafe extern "C" fn fg_driver_join(_: *const u8, _: u32) -> i32 {
        with(|h| h.attempts.push((*addr_of_mut!(SELECTED)).bssid[5]));
        1
    }
    #[no_mangle]
    extern "C" fn fg_driver_scan(_: i32) -> i32 {
        with(|h| h.scan)
    }
    #[no_mangle]
    extern "C" fn fg_driver_scan_started() -> i32 {
        with(|h| h.scanning as i32)
    }
    #[no_mangle]
    extern "C" fn fg_driver_link() -> i32 {
        with(|h| h.link)
    }
    #[no_mangle]
    extern "C" fn fg_driver_mac(_: *mut u8) {}
    #[no_mangle]
    extern "C" fn station_net_begin_join(_: *const u8) -> i32 {
        1
    }
    #[no_mangle]
    extern "C" fn station_net_join_step() -> i32 {
        with(|h| h.dhcp)
    }
    #[no_mangle]
    extern "C" fn station_net_has_address() -> i32 {
        with(|h| (h.dhcp == 1) as i32)
    }
    #[no_mangle]
    extern "C" fn station_net_close() {}
    #[no_mangle]
    extern "C" fn station_net_uuid(_: *mut u8) -> i32 {
        0
    }
    #[no_mangle]
    extern "C" fn open_sockets_poll(_: *mut u8, online: u32) {
        with(|h| h.sockets_online_calls.push(online));
    }
    #[no_mangle]
    extern "C" fn fg_cell_qmi_poll() {}
    #[no_mangle]
    extern "C" fn fg_cell_bearer_generation() -> u32 { 1 }
    #[no_mangle]
    extern "C" fn open_sockets_active() -> u32 { 0 }
    #[no_mangle]
    unsafe extern "C" fn fg_cell_qmi_status(out: *mut FgCellQmiStatus) -> i32 {
        if out.is_null() { return 0; }
        with(|h| *out = h.cell_qmi);
        1
    }
    #[no_mangle]
    extern "C" fn fg_cell_set_enabled(en: i32) {
        with(|h| {
            h.cell_qmi.enabled = en as u8;
            h.cell_qmi.probe_only = (en == 2) as u8;
        });
    }
    #[no_mangle]
    unsafe extern "C" fn fg_cell_set_apn(apn: *const u8, ip_family: i32) {
        with(|h| {
            h.cell_qmi.apn.fill(0);
            for i in 0..63 {
                let b = *apn.add(i);
                h.cell_qmi.apn[i] = b;
                if b == 0 { break; }
            }
            h.cell_qmi.ip_family = ip_family as u8;
        });
    }
    #[no_mangle]
    unsafe extern "C" fn fg_cell_set_pin(_: *const u8) {}
    #[no_mangle]
    extern "C" fn fg_cell_ipa_poll() {}
    #[no_mangle]
    extern "C" fn fg_cell_ipa_ready() -> i32 { 0 }
    #[no_mangle]
    extern "C" fn fg_cell_ipa_tx_batch(_: i32) {}
    #[no_mangle]
    extern "C" fn fg_cell_ipa_tx_pending() -> i32 { 0 }
    #[no_mangle]
    unsafe extern "C" fn fg_cell_qmap_tx(_: u8, _: *const u8, _: u16) -> i32 { -1 }
    #[no_mangle]
    unsafe extern "C" fn fg_cell_qmap_rx_pop(_: *mut u8, _: *mut u8, _: u16, _: *mut u16) -> i32 { 0 }
    #[no_mangle]
    extern "C" fn cell_netif_set_io(
        _: Option<unsafe extern "C" fn(u8, *const u8, u16) -> i32>,
        _: Option<unsafe extern "C" fn(*mut u8, *mut u8, u16, *mut u16) -> i32>,
        _: Option<unsafe extern "C" fn() -> i32>,
    ) {}
    #[no_mangle]
    extern "C" fn cell_netif_apply_config(_: *const CellBearerCfg) -> i32 { 0 }
    #[no_mangle]
    extern "C" fn cell_netif_close() {
        with(|h| {
            h.cell_online = false;
            h.cell_default = false;
            h.cell_clat = false;
        });
    }
    #[no_mangle]
    extern "C" fn cell_netif_sync_route(wifi_online: i32, _: i32) -> i32 {
        with(|h| {
            h.cell_sync_calls += 1;
            h.cell_route_calls.push(wifi_online);
            h.cell_default = wifi_online == 0 && h.cell_online;
            0
        })
    }
    #[no_mangle]
    extern "C" fn cell_netif_poll() {}
    #[no_mangle]
    extern "C" fn cell_netif_is_online() -> i32 { with(|h| h.cell_online as i32) }
    #[no_mangle]
    extern "C" fn cell_netif_is_default() -> i32 { with(|h| h.cell_default as i32) }
    #[no_mangle]
    extern "C" fn cell_netif_clat_active() -> i32 { with(|h| h.cell_clat as i32) }
    #[no_mangle]
    extern "C" fn cell_netif_rx_frames() -> u32 { 0 }
    #[no_mangle]
    extern "C" fn cell_netif_tx_frames() -> u32 { 0 }
    #[no_mangle]
    extern "C" fn cell_netif_active_ipv4_host() -> u32 {
        with(|h| if h.cell_clat { 0xc0000004 } else { h.cell_qmi.ipv4_addr })
    }
    #[no_mangle]
    unsafe extern "C" fn cell_netif_get_clat_cfg(out: *mut Clat464Cfg) {
        if !out.is_null() { *out = c_zero_init(); }
    }
    #[no_mangle]
    extern "C" fn fg_radio_stage(stage: u32) {
        with(|h| h.stage = stage);
    }
    #[no_mangle]
    extern "C" fn fg_wifi_signal(channel: u32, rssi: i32) {
        with(|h| h.signal = (channel, rssi));
    }
    #[no_mangle]
    extern "C" fn fg_wifi_counts(_: *mut u32, _: *mut u32) -> u32 { with(|h| h.gtk_install_seen as u32) }
    #[no_mangle]
    extern "C" fn fg_wifi_event(_: u32, _: u32) {}
    #[no_mangle]
    extern "C" fn fg_location_query(_: u32, _: *mut u8) -> i32 {
        -1
    }
}

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn ap(id: u8, name: u8, channel: u8) -> AccessPoint {
    let mut ssid = [0; 32];
    ssid[0] = name;
    AccessPoint {
        bssid: [2, 0, 0, 0, 0, id],
        ssid,
        ssid_len: 1,
        channel,
        akm: 2,
        wpa2_psk_ccmp: true,
        ..AccessPoint::default()
    }
}

#[test]
fn full_scan_admits_the_observed_active_radio_and_keeps_switch_targets() {
    for open in [false, true] {
        let mut results = Results::default();
        let active = AccessPoint { open, rssi: -90, ..ap(1, 11, 6) };
        let pin = Some(active.bssid);
        // Other radios sharing the name fill the entire table before the active one.
        for id in 2..66 {
            let neighbor = AccessPoint { open, rssi: if id == 9 { -75 } else { -55 }, ..ap(id, 11, 36) };
            results.record(neighbor, pin);
        }
        assert_eq!(results.ap_count, 64);
        assert!(!results.aps.iter().any(|p| p.bssid == active.bssid));
        results.record(active, pin);
        assert!(results.aps.iter().any(|p| p.bssid == active.bssid));
        assert!(!results.aps.iter().any(|p| p.bssid == ap(9, 11, 36).bssid));
        assert!(select(&results, &[], active.profile_id()).is_some());

        let other = AccessPoint { rssi: -30, ..ap(66, 12, 36) };
        results.record(other, pin);
        assert!(results.aps.iter().any(|p| p.bssid == active.bssid));
        assert!(select(&results, &[], other.profile_id()).is_some());
        assert_eq!(results.ap_count, 64);

        // Later observations still update the active row's signal and eligibility.
        let unsupported = AccessPoint { channel: 169, rssi: -86, ..active };
        results.record(unsupported, pin);
        assert!(results.aps.iter().any(|p| p.bssid == active.bssid && p.rssi == -86));
        assert!(select(&results, &[], active.profile_id()).is_none());
    }
}

#[test]
fn disconnected_scan_ranks_all_radios_and_g_pure_keeps_its_ssid_preference() {
    use scan::passive_scan::ScanResults;
    let weak = AccessPoint { rssi: -90, ..ap(1, 11, 6) };
    let known = AccessPoint { rssi: -80, ..ap(2, 11, 6) };
    let strong = AccessPoint { rssi: -30, ..ap(3, 12, 36) };
    let mut results = ScanResults::<2>::default();
    for entry in [weak, known, strong] { results.record(entry, None); }
    assert!(!results.aps.iter().any(|p| p.bssid == weak.bssid));
    assert!(results.aps.iter().any(|p| p.bssid == strong.bssid));

    results.clear();
    results.preferred_ssid = weak.ssid;
    results.preferred_len = weak.ssid_len;
    for entry in [weak, strong, known] { results.record(entry, None); }
    assert!(results.aps.iter().all(|p| p.ssid == weak.ssid));
}

fn radio(aps: &[AccessPoint]) -> Radio {
    hardware::with(|h| {
        *h = hardware::Fake {
            stopped: true,
            ..Default::default()
        }
    });
    unsafe {
        let results = &mut *addr_of_mut!(RESULTS);
        results.clear();
        results.aps[..aps.len()].copy_from_slice(aps);
        results.ap_count = aps.len();
        PREVIOUS_COUNT = 0;
    }
    Radio {
        available: true,
        enabled: true,
        connected: 0,
        key: None,
        recovery: None,
        draining: false,
        job: None,
        token: 0,
        waiting: false,
        result: None,
        cell_gen: 0,
    }
}
fn join(r: &mut Radio, ap: AccessPoint) -> Message {
    let mut m = Message::new(EXECUTE, PROFILE, ap.profile_id());
    m.data = [1; 32];
    r.dispatch(&m)
}
fn advance(r: &mut Radio, t: u32) {
    hardware::with(|h| h.now = t);
    r.advance(t);
}
fn complete(r: &mut Radio, t: u32) {
    hardware::with(|h| {
        h.link = 1;
        h.dhcp = 1;
    });
    for dt in 0..3 {
        advance(r, t + dt);
    }
}

#[test]
fn pending_scan_remains_queryable_and_has_separate_bringup_and_scan_deadlines() {
    let _lock = SERIAL.lock().unwrap();
    let mut r = radio(&[]);
    let token = r.dispatch(&Message::new(EXECUTE, RADIO, 1));
    assert_eq!(token.op, RADIO_PENDING);
    advance(&mut r, 23_000);
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).op, OK);
    hardware::with(|h| h.scanning = true);
    advance(&mut r, 23_999);
    advance(&mut r, 35_000);
    assert_eq!(r.dispatch(&token).op, RADIO_PENDING);
    advance(&mut r, 36_000);
    assert_eq!(r.dispatch(&token).op, OFFLINE);
    assert_eq!(r.dispatch(&token).op, INVALID);
}
#[test]
fn failed_switch_tries_an_alternate_and_returns_original_error_after_rollback() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let b = ap(2, 2, 36);
    let c = ap(3, 2, 6);
    let mut r = radio(&[a, b, c]);
    let first = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&first).value, a.profile_id());
    let token = join(&mut r, b);
    hardware::with(|h| h.stopped = false);
    advance(&mut r, 5);
    assert_eq!(r.dispatch(&token).op, RADIO_PENDING);
    hardware::with(|h| {
        h.stopped = true;
        h.link = -1;
    });
    advance(&mut r, 6);
    advance(&mut r, 7);
    advance(&mut r, 8);
    hardware::with(|h| h.link = -3);
    advance(&mut r, 9);
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[2], 1);
    assert!(r.dispatch(&Message::new(GET, RADIO, 0)).text().starts_with(b"WIFI RECONNECTING"));
    assert_eq!(r.dispatch(&token).op, RADIO_PENDING);
    complete(&mut r, 10);
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[2], 0);
    let response = r.dispatch(&token);
    assert_eq!((response.op, response.value), (OFFLINE, JOIN_AUTH));
    assert_eq!(
        r.dispatch(&Message::new(GET, PROFILE, 0)).value,
        a.profile_id()
    );
    hardware::with(|h| assert_eq!(h.attempts, [1, 2, 3, 1]));
}
#[test]
fn rollback_recovers_the_old_network_on_another_ap_after_returning_the_target_error() {
    let _lock = SERIAL.lock().unwrap();
    let old = ap(1, 1, 36);
    let other_radio = ap(2, 1, 6);
    let target = ap(3, 2, 36);
    let mut r = radio(&[old, other_radio, target]);
    let first = join(&mut r, old);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&first).value, old.profile_id());

    let ticket = join(&mut r, target);
    advance(&mut r, 4);
    hardware::with(|h| h.link = -3);
    advance(&mut r, 5); // The requested profile refuses authentication.
    advance(&mut r, 6);
    hardware::with(|h| h.link = -1);
    advance(&mut r, 7); // The previously connected AP is unavailable.
    let reply = r.dispatch(&ticket);
    assert_eq!((reply.op, reply.value), (OFFLINE, JOIN_AUTH));
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[2], 1);
    hardware::with(|h| assert_eq!(h.attempts, [1, 3, 1]));

    // Only a different AP on the same saved network receives the recovery join.
    advance(&mut r, 2_006);
    hardware::with(|h| assert_eq!(h.attempts, [1, 3, 1]));
    complete(&mut r, 2_007);
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).value, old.profile_id());
    hardware::with(|h| assert_eq!(h.attempts, [1, 3, 1, 2]));
}

#[test]
fn dhcp_timeout_and_status_read_while_acquiring() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let mut r = radio(&[a]);
    let token = join(&mut r, a);
    hardware::with(|h| h.link = 1);
    advance(&mut r, 1);
    advance(&mut r, 2);
    advance(&mut r, 30_001);
    assert_eq!(r.dispatch(&Message::new(GET, NETWORK, 0)).value, 0);
    assert_eq!(r.dispatch(&token).op, RADIO_PENDING);
    advance(&mut r, 30_002);
    assert_eq!(r.dispatch(&token).value, JOIN_NO_ADDRESS);
}
#[test]
fn relink_falls_back_to_another_radio_without_an_external_ticket() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 36);
    let b = ap(2, 1, 6);
    let mut r = radio(&[a, b]);
    let token = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&token).op, OK);
    r.lost_link(5);
    hardware::with(|h| h.link = -1);
    advance(&mut r, 505);
    advance(&mut r, 506);
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[2], 1);
    complete(&mut r, 2506);
    assert_eq!(r.connected, a.profile_id());
    hardware::with(|h| assert_eq!(h.attempts, [1, 1, 2]));
}

#[test]
fn late_stop_unblocks_the_next_request_after_a_foreground_timeout() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let mut r = radio(&[a]);
    let token = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&token).op, OK);
    hardware::with(|h| h.stopped = false);
    let leave = r.dispatch(&Message::new(EXECUTE, PROFILE, 0));
    advance(&mut r, 2003);
    assert_eq!(r.dispatch(&leave).op, OFFLINE);
    let next = join(&mut r, a);
    advance(&mut r, 2004);
    hardware::with(|h| assert_eq!(h.attempts.len(), 1));
    hardware::with(|h| h.stopped = true);
    complete(&mut r, 2005);
    assert_eq!(r.dispatch(&next).op, OK);
}

#[test]
fn stalled_switch_keeps_the_previous_profile_until_a_late_stop() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let b = ap(2, 2, 36);
    let mut r = radio(&[a, b]);
    let first = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&first).op, OK);
    hardware::with(|h| h.stopped = false);
    let next = join(&mut r, b);
    for t in [2_004, 4_005, 8_006] {
        advance(&mut r, t);
    }
    assert_eq!(r.dispatch(&next).value, JOIN_NO_ANSWER);
    // Even a stop later than every backoff interval must preserve recovery.
    for t in [12_007, 20_008, 30_009, 40_010, 50_011] {
        advance(&mut r, t);
    }
    hardware::with(|h| assert_eq!(h.attempts, [1]));
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[2], 1);
    hardware::with(|h| h.stopped = true);
    complete(&mut r, 50_012);
    assert_eq!(r.connected, a.profile_id());
    hardware::with(|h| assert_eq!(h.attempts, [1, 1]));
}

#[test]
fn a_dhcp_offer_at_link_loss_does_not_complete_a_switch() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let b = ap(2, 2, 36);
    let mut r = radio(&[a, b]);
    let first = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&first).op, OK);
    let next = join(&mut r, b);
    advance(&mut r, 4);
    advance(&mut r, 5);
    hardware::with(|h| {
        h.link = -1;
        h.dhcp = 1;
    });
    advance(&mut r, 6);
    assert_eq!(r.dispatch(&next).op, RADIO_PENDING);
    complete(&mut r, 7);
    let reply = r.dispatch(&next);
    assert_eq!((reply.op, reply.value), (OFFLINE, JOIN_NO_ANSWER));
    assert_eq!(r.connected, a.profile_id());
}

#[test]
fn user_disconnect_cancels_a_deferred_rollback_after_target_failure() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let b = ap(2, 2, 36);
    let mut r = radio(&[a, b]);
    let first = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&first).op, OK);
    let next = join(&mut r, b);
    advance(&mut r, 4);
    hardware::with(|h| {
        h.link = -3;
        h.stopped = false;
    });
    advance(&mut r, 5);
    advance(&mut r, 2_005);
    let error = r.dispatch(&next);
    assert_eq!((error.op, error.value), (OFFLINE, JOIN_AUTH));
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[2], 1);
    let leave = r.dispatch(&Message::new(EXECUTE, PROFILE, 0));
    hardware::with(|h| h.stopped = true);
    advance(&mut r, 2_006);
    assert_eq!(r.dispatch(&leave).op, OK);
    complete(&mut r, 10_000);
    assert_eq!(r.connected, 0);
    hardware::with(|h| assert_eq!(h.attempts, [1, 2]));
}

#[test]
fn completed_scan_count_uses_the_current_access_point_table() {
    let _lock = SERIAL.lock().unwrap();
    let _r = radio(&[ap(1, 1, 6), ap(2, 1, 36)]);
    unsafe {
        assert_eq!(fg_station_scan_result_count(), 2);
        fg_station_clear();
        assert_eq!(fg_station_scan_result_count(), 0);
    }
}

#[test]
fn usb_and_profile_share_the_last_connected_signal_until_disconnect() {
    let _lock = SERIAL.lock().unwrap();
    let a = AccessPoint {
        rssi: -63,
        ..ap(1, 1, 6)
    };
    let mut r = radio(&[a]);
    let token = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&token).op, OK);
    hardware::with(|h| assert_eq!(h.signal, (6, -63)));
    assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[12], 0);
    hardware::with(|h| h.gtk_install_seen = true);
    unsafe {
        (*addr_of_mut!(RESULTS)).aps[0].rssi = -51;
    }
    let profile = r.dispatch(&Message::new(GET, PROFILE, 0));
    assert_eq!((profile.data[0], profile.data[1] as i8), (6, -51));
    assert_eq!(profile.data[12], 1);
    unsafe {
        (*addr_of_mut!(RESULTS)).clear();
    }
    assert_eq!(r.publish_signal(), (6, -51));
    hardware::with(|h| assert_eq!(h.signal, (6, -51)));
    r.dispatch(&Message::new(EXECUTE, PROFILE, 0));
    hardware::with(|h| assert_eq!(h.signal, (0, 0)));
}

// Run the worker cell transitions alongside the actual Radio dispatcher.
#[path = "../../../runtime/lanes.rs"]
mod lanes;

#[test]
fn cancel_a_pending_join_during_association_or_dhcp_and_fence_the_next_one() {
    let _lock = SERIAL.lock().unwrap();
    for advance_to_dhcp in [false, true] {
        let a = ap(1, 1, 6);
        let b = ap(2, 2, 36);
        let mut r = radio(&[a, b]);
        let first = join(&mut r, a);
        complete(&mut r, 1);
        assert_eq!(r.dispatch(&first).op, OK);
        let pending = join(&mut r, b);
        advance(&mut r, 4);
        if advance_to_dhcp {
            advance(&mut r, 5);
        }
        let cancel = Message::new(RADIO_CANCEL, 0, pending.value);
        assert_eq!(r.dispatch(&Message::new(RADIO_CANCEL, 0, first.value)).op, INVALID);
        assert_eq!(r.dispatch(&cancel).op, OFFLINE);
        assert_eq!(r.dispatch(&pending).op, INVALID);
        assert_eq!(r.dispatch(&Message::new(GET, PROFILE, 0)).data[2], 1);
        hardware::with(|h| h.stopped = false);
        let next = join(&mut r, a);
        advance(&mut r, 7);
        hardware::with(|h| assert_eq!(h.attempts, [1, 2]));
        assert_eq!(r.dispatch(&cancel).op, INVALID);
        hardware::with(|h| h.stopped = true);
        complete(&mut r, 8);
        assert_eq!(r.dispatch(&next).value, a.profile_id());
    }
}

#[test]
fn cellular_ipc_and_wifi_failover_keep_sockets_online() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let mut r = radio(&[a]);
    hardware::with(|h| {
        h.cell_qmi = c_zero_init();
        h.cell_qmi.sim_state = 4;
        h.cell_qmi.enabled = 1;
        h.cell_qmi.nas_registered = 1;
        h.cell_qmi.ps_attached = 1;
        h.cell_qmi.rat = 8;
        h.cell_qmi.signal_bars = 3;
        h.cell_qmi.wds_up = 2;
        h.cell_qmi.ip_family = 6;
        h.cell_qmi.mtu = 1420;
        h.cell_qmi.rsrp_dbm = -95;
        h.cell_qmi.rssi_dbm = -72;
        h.cell_qmi.mcc[..3].copy_from_slice(b"310");
        h.cell_qmi.mnc[..3].copy_from_slice(b"260");
        h.cell_qmi.mnc_len = 3;
        h.cell_qmi.operator_name[..8].copy_from_slice(b"T-Mobile");
        h.cell_qmi.apn[..17].copy_from_slice(b"fast.t-mobile.com");
        h.cell_qmi.iccid_valid = 1;
        h.cell_qmi.iccid[..6].copy_from_slice(b"890126");
        h.cell_online = true;
        h.cell_default = true;
        h.cell_clat = true;
        h.sockets_online_calls.clear();
        h.cell_route_calls.clear();
    });

    let p0 = r.dispatch(&Message::new(GET, CELLULAR, 0));
    assert_eq!(p0.op, OK);
    assert_ne!(p0.value & CELL_FLAG_AVAILABLE, 0);
    assert_ne!(p0.value & CELL_FLAG_ENABLED, 0);
    assert_ne!(p0.value & CELL_FLAG_CLAT, 0);
    assert_ne!(p0.value & CELL_FLAG_DEFAULT, 0);
    assert_eq!((p0.value >> 4) & 7, 3);
    assert_eq!(p0.arg as i16, -95);
    assert_eq!((p0.arg >> 16) as u16, 1420);
    assert_eq!(&p0.data[0..3], b"310");
    assert_eq!(&p0.data[4..7], b"260");
    assert_eq!(&p0.data[8..16], b"T-Mobile");
    assert_eq!(u32::from_le_bytes(p0.tail[0..4].try_into().unwrap()), 0xc0000004);

    let p1 = r.dispatch(&Message::new(GET, CELLULAR, 1));
    assert_eq!(p1.op, OK);
    assert_eq!(&p1.data[0..17], b"fast.t-mobile.com");

    let p2 = r.dispatch(&Message::new(GET, CELLULAR, 2));
    assert_eq!(p2.op, OK);
    assert_eq!(&p2.data[0..6], b"890126");

    let mut set_apn = Message::new(EXECUTE, CELLULAR, CELL_CMD_SET_APN).with_arg(6);
    set_apn.put_text(b"wholesale");
    assert_eq!(r.dispatch(&set_apn).op, OK);
    let p1_after = r.dispatch(&Message::new(GET, CELLULAR, 1));
    assert_eq!(&p1_after.data[0..9], b"wholesale");

    // Join Wi-Fi -> switches default away from cell; close_link() fails back over to cell online=1.
    let token = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&token).op, OK);
    hardware::with(|h| assert_eq!(h.cell_route_calls.last().copied(), Some(1)));
    r.dispatch(&Message::new(EXECUTE, PROFILE, 0));
    hardware::with(|h| {
        assert_eq!(h.cell_route_calls.last().copied(), Some(0));
        assert_eq!(h.sockets_online_calls.last().copied(), Some(1));
    });
}

#[test]
fn active_burst_gate_yields_through_grace_window_and_idles_after() {
    let mut gate = ActiveBurstGate::new();
    let grace = 3;
    assert!(!gate.should_yield(false, 100, grace));
    assert!(gate.should_yield(true, 100, grace));
    assert!(gate.should_yield(false, 101, grace));
    assert!(gate.should_yield(false, 102, grace));
    assert!(!gate.should_yield(false, 103, grace));
    assert!(!gate.should_yield(false, 500, grace));

    // Verify u32 tick wraparound preserves exact grace duration.
    let start = u32::MAX - 1;
    assert!(gate.should_yield(true, start, grace));
    assert!(gate.should_yield(false, start.wrapping_add(2), grace));
    assert!(!gate.should_yield(false, start.wrapping_add(3), grace));
}

#[test]
fn modem_fatal_ssr_tears_down_wifi_and_cellular_to_offline() {
    let _lock = SERIAL.lock().unwrap();
    let a = ap(1, 1, 6);
    let mut r = radio(&[a]);
    hardware::with(|h| {
        h.cell_qmi = c_zero_init();
        h.cell_qmi.enabled = 1;
        h.cell_qmi.state = 5;
        h.cell_qmi.wds_up = 2;
        h.cell_online = true;
        h.cell_default = false;
        h.cell_clat = true;
        h.sockets_online_calls.clear();
        h.cell_route_calls.clear();
    });
    let token = join(&mut r, a);
    complete(&mut r, 1);
    assert_eq!(r.dispatch(&token).op, OK);
    assert_eq!(r.connected, a.profile_id());

    // Simulate MPSS fatal SSR while both Wi-Fi was connected and Cellular was online:
    // transport becomes unavailable, leave_step succeeds cleanly (no permanent drain wedge),
    // cellular netif closes, and sockets transition to offline (0 -> ENETUNREACH).
    r.recovery = Some((r.active_profile().unwrap(), 0, 2));
    hardware::with(|h| {
        h.stopped = false;
        h.cell_qmi.state = 6; /* FG_CELL_STATE_ERROR */
        h.cell_qmi.wds_up = 0;
    });
    assert!(r.sync_transport_available(false));
    assert!(!r.available);
    assert_eq!(r.connected, 0);
    assert!(r.recovery.is_none());
    hardware::with(|h| assert_eq!(h.stage, 1));

    // Draining must finish cleanly without returning to an endless wedge even with stopped == false.
    r.advance(10);
    assert!(!r.draining);
    assert!(r.recovery.is_none());

    // Simulate Radio::run socket online arbitration once transport is dead.
    let cell_up = r.available && unsafe { cell_netif_is_online() } != 0;
    let online = r.available && (r.connected != 0 || cell_up);
    assert!(!cell_up);
    assert!(!online);
    unsafe { open_sockets_poll(SOCKETS, online as u32) };
    hardware::with(|h| {
        assert!(!h.cell_online);
        assert_eq!(h.sockets_online_calls.last().copied(), Some(0));
    });
    r.sync_cellular();
    hardware::with(|h| assert!(!h.cell_online));
}

#[test]
fn daily_cellular_limit_stops_the_bearer_and_respects_manual_off() {
    let _lock = SERIAL.lock().unwrap();
    let mut r = radio(&[]);
    hardware::with(|h| {
        h.cell_qmi.enabled = 1;
        h.cell_qmi.sim_state = 4;
        h.cell_qmi.state = 5;
        h.cell_online = true;
        h.cell_default = true;
    });
    let budget = |day: u32, ceiling: u32| {
        let mut m = Message::new(EXECUTE, CELLULAR, CELL_CMD_METER).with_arg(ceiling);
        m.data[..4].copy_from_slice(&day.to_le_bytes());
        m
    };
    // Exhaust each durable reservation before extending it. Only the final one can stop LTE.
    for step in 1..=200 {
        let m = budget(100, step * 500_000);
        assert_eq!(r.dispatch(&m).op, OK);
        for _ in 0..499 {
            assert_eq!(meter::fg_admit_ip(750, 0), 1);
            assert_eq!(meter::fg_admit_ip(250, 1), 1);
        }
        if step == 200 {
            break;
        }
        assert_eq!(meter::fg_admit_ip(1000, 1), 1);
        assert_eq!(meter::fg_admit_ip(1, 0), 0);
        assert_eq!(r.dispatch(&m).data[0], 0);
    }
    let m = budget(100, 100_000_000);
    // A packet larger than the balance is rejected whole.
    let before = r.dispatch(&m);
    assert_eq!(before.value + before.arg, 99_999_000);
    assert_eq!(meter::fg_admit_ip(1001, 0), 0);
    assert_eq!(meter::fg_admit_ip(1, 1), 0);
    r.sync_cellular();
    let paused = r.dispatch(&m);
    assert_eq!(paused.value + paused.arg, 99_999_000);
    assert_eq!(paused.data[0], 1);
    hardware::with(|h| {
        assert_eq!(h.cell_qmi.enabled, 0);
        assert!(!h.cell_online)
    });
    let enable = Message::new(EXECUTE, CELLULAR, CELL_CMD_SET_ENABLED).with_arg(1);
    r.dispatch(&enable);
    hardware::with(|h| assert_eq!(h.cell_qmi.enabled, 0));
    // An automatic stop resumes tomorrow. A manual stop stays off.
    r.dispatch(&budget(101, 100_000_000));
    r.sync_cellular();
    hardware::with(|h| assert_eq!(h.cell_qmi.enabled, 1));
    for _ in 0..100_000 {
        assert_eq!(meter::fg_admit_ip(1000, 1), 1);
    }
    r.sync_cellular();
    let exact = r.dispatch(&budget(101, 100_000_000));
    assert_eq!(exact.value + exact.arg, 100_000_000);
    assert_eq!(meter::fg_admit_ip(1, 0), 0);
    hardware::with(|h| assert_eq!(h.cell_qmi.enabled, 0));
    r.dispatch(&Message::new(EXECUTE, CELLULAR, CELL_CMD_SET_ENABLED).with_arg(0));
    r.dispatch(&budget(102, 500_000));
    r.sync_cellular();
    hardware::with(|h| assert_eq!(h.cell_qmi.enabled, 0));
}
