//! Badges noticing each other over BLE: every badge advertises a marker and, at the same time,
//! scans for the marker of others.
//!
//! Advertisement (31 of 31 bytes): flags, the Nordic UART Service UUID (console), and
//! manufacturer data: company `0xFFFF` (test/unassigned), [`MAGIC`], [`VERSION`], and 3 bytes
//! that are still free (0), for what badges will want to tell each other. The name is in the scan
//! response; it isn't needed here, a badge's ID is the last two bytes of its address.
//!
//! Scanning is passive (it never transmits) and runs for [`SCAN_WINDOW`] of every
//! [`SCAN_INTERVAL`]; the controller fits advertising and a console connection around it. A
//! discovery ends after [`DISCOVERY`] and [`scan_task`] starts the next one.
//!
//! The scanning is done in the *central* role, although the badge never connects to anything: next
//! to the peripheral role, WCH's library runs a central (their CentPeri example), but not an
//! observer (tried: the peripheral role then never starts, and nothing is advertised).

use core::cell::RefCell;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use ch58x_hal as hal;
use ch58x_rs_kit::ble_periph::{is_advertising, nus};
use ch58x_rs_kit::log;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{with_timeout, Duration, Instant, Timer};
use hal::ble::ffi::*;
use hal::ble::gap::*;

use crate::power;
use crate::text::Line;

const COMPANY_ID: u16 = 0xFFFF;
const MAGIC: [u8; 2] = [0x40, 0xC3];
const VERSION: u8 = 1;

/// In 0.625 ms units: listen 50 ms of every 100 ms.
const SCAN_INTERVAL: u16 = 160;
const SCAN_WINDOW: u16 = 80;
/// Length of one discovery, in 0.625 ms units: 10 s.
const DISCOVERY: u16 = 16_000;
/// A badge not heard for this long is gone (it advertises every 0.5 s).
const TIMEOUT: Duration = Duration::from_secs(10);
/// Badges remembered at once. In a bigger crowd the ones with the strongest signal stay.
pub const MAX: usize = 24;

#[derive(Clone, Copy)]
pub struct Badge {
    addr: [u8; 6], // LSB first
    /// Smoothed signal strength, 1/16 dBm.
    rssi16: i16,
    last_seen: Instant,
}

impl Badge {
    /// As in the badge's name, `40c3-XXXX`.
    pub fn id(&self) -> u16 {
        id(&self.addr)
    }
    pub fn rssi(&self) -> i16 {
        self.rssi16 / 16
    }
}

fn id(addr: &[u8; 6]) -> u16 {
    u16::from_le_bytes([addr[0], addr[1]])
}

pub type List = [Option<Badge>; MAX];
static BADGES: Mutex<CriticalSectionRawMutex, RefCell<List>> = Mutex::new(RefCell::new([None; MAX]));
static OWN_ID: AtomicU32 = AtomicU32::new(0);
/// Advertisements received from any device since boot (shows that scanning works).
static REPORTS: AtomicU32 = AtomicU32::new(0);
static DISCOVERY_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn own_id() -> u16 {
    OWN_ID.load(Relaxed) as u16
}

pub fn reports() -> u32 {
    REPORTS.load(Relaxed)
}

/// Whether any other badge is around.
pub fn any() -> bool {
    BADGES.lock(|b| b.borrow().iter().any(Option::is_some))
}

/// The badges around, strongest signal first, and how many there are.
pub fn list() -> (List, usize) {
    let mut list = BADGES.lock(|b| *b.borrow());
    list.sort_unstable_by_key(|b| b.map_or(i16::MAX, |b| -b.rssi16));
    let count = list.iter().flatten().count();
    (list, count)
}

extern "C" {
    // missing in ch58x-hal
    fn GAPRole_CentralStartDiscovery(mode: u8, active_scan: u8, white_list: u8) -> bStatus_t;
    fn GAPRole_CentralCancelDiscovery() -> bStatus_t;
}

/// Set up advertisement and scanning. Call after the kit's `common_init_named` and `nus::init`
/// (which set their own advertisement), before the device is started.
pub unsafe fn init(own_addr: [u8; 6]) {
    OWN_ID.store(id(&own_addr) as u32, Relaxed);

    static mut ADVERT: [u8; 31] = [0; 31]; // the stack may keep the pointer
    let mut advert = Line::<31>::new();
    let mut push = |bytes: &[u8]| bytes.iter().for_each(|&b| advert.push(b).unwrap());
    push(&[2, GAP_ADTYPE_FLAGS, GAP_ADTYPE_FLAGS_GENERAL | GAP_ADTYPE_FLAGS_BREDR_NOT_SUPPORTED]);
    push(&[17, GAP_ADTYPE_128BIT_MORE]);
    push(&nus::SERVICE_UUID);
    push(&[9, GAP_ADTYPE_MANUFACTURER_SPECIFIC]);
    push(&COMPANY_ID.to_le_bytes());
    push(&MAGIC);
    push(&[VERSION, 0, 0, 0]);
    let data = &raw mut ADVERT;
    (*data).copy_from_slice(advert.as_bytes());
    GAPRole_SetParameter(GAPROLE_ADVERT_DATA, 31, data as _).unwrap();

    GAPRole_CentralInit().unwrap();
    GAP_SetParamValue(TGAP_DISC_SCAN, DISCOVERY).unwrap();
    GAP_SetParamValue(TGAP_DISC_SCAN_INT, SCAN_INTERVAL).unwrap();
    GAP_SetParamValue(TGAP_DISC_SCAN_WIND, SCAN_WINDOW).unwrap();
    // report every advertisement, not one per device: keeps signal strength and last_seen fresh
    GAP_SetParamValue(TGAP_FILTER_ADV_REPORTS, 0).unwrap();
}

/// Whether advertising data carries the badge marker.
fn is_badge(mut data: &[u8]) -> bool {
    // AD structures: length (type + data), type, data
    while let [len, rest @ ..] = data {
        let len = *len as usize;
        if len == 0 || len > rest.len() {
            return false;
        }
        let (ad, next) = rest.split_at(len);
        if let [GAP_ADTYPE_MANUFACTURER_SPECIFIC, c0, c1, m0, m1, _version, ..] = *ad {
            if u16::from_le_bytes([c0, c1]) == COMPANY_ID && [m0, m1] == MAGIC {
                return true;
            }
        }
        data = next;
    }
    false
}

/// A badge was heard. Returns whether it is new.
fn heard(addr: [u8; 6], rssi: i8) -> bool {
    let (now, rssi16) = (Instant::now(), rssi as i16 * 16);
    BADGES.lock(|b| {
        let mut b = b.borrow_mut();
        if let Some(known) = b.iter_mut().flatten().find(|k| k.addr == addr) {
            known.rssi16 += (rssi16 - known.rssi16) / 4;
            known.last_seen = now;
            return false;
        }
        // a free slot, else the weakest badge's if this one is stronger
        let slot = b.iter_mut().min_by_key(|s| s.map_or(i16::MIN, |k| k.rssi16)).unwrap();
        if slot.is_some_and(|weakest| weakest.rssi16 >= rssi16) {
            return false;
        }
        *slot = Some(Badge { addr, rssi16, last_seen: now });
        true
    })
}

/// Forget badges that weren't heard for [`TIMEOUT`].
fn expire() {
    let now = Instant::now();
    loop {
        // one at a time, to log outside the critical section
        let gone = BADGES.lock(|b| {
            b.borrow_mut().iter_mut().find(|s| s.is_some_and(|k| now.saturating_duration_since(k.last_seen) > TIMEOUT))
                .and_then(Option::take)
        });
        let Some(gone) = gone else { return };
        log!("Nearby: 40c3-{:04X} gone", gone.id());
    }
}

/// Runs in thread mode, from the BLE stack.
unsafe extern "C" fn on_event(event: *mut gapRoleEvent_t) {
    let event = &*event;
    match event.gap.opcode {
        GAP_DEVICE_INFO_EVENT => {
            REPORTS.store(REPORTS.load(Relaxed).wrapping_add(1), Relaxed); // no atomic add on this core
            let info = &event.deviceInfo;
            if info.pEvtData.is_null() {
                return;
            }
            let data = core::slice::from_raw_parts(info.pEvtData, info.dataLen as usize);
            if is_badge(data) && heard(info.addr, info.rssi) {
                log!("Nearby: 40c3-{:04X} appeared, {} dBm", id(&info.addr), info.rssi);
            }
        }
        GAP_DEVICE_DISCOVERY_EVENT => DISCOVERY_DONE.signal(()),
        _ => {}
    }
}

/// Keeps scanning, and forgets badges that left.
#[embassy_executor::task]
pub async fn scan_task(task_id: u8) -> ! {
    // the peripheral role starts the device first
    while !is_advertising() {
        Timer::after_millis(100).await;
    }
    // the stack keeps both pointers; no bonding callbacks: nothing is ever connected in this role
    static mut BOND_CB: gapBondCBs_t = gapBondCBs_t { passcodeCB: None, pairStateCB: None, oobCB: None };
    static mut CALLBACK: gapCentralRoleCB_t = gapCentralRoleCB_t { rssiCB: None, eventCB: Some(on_event), ChangCB: None };
    if let Err(e) = unsafe { GAPRole_CentralStartDevice(task_id, &raw mut BOND_CB, &raw mut CALLBACK) } {
        log!("Nearby: central role not started: {:?}", e);
    }
    Timer::after_millis(100).await;

    let mut scanning = false;
    let mut failed = false;
    loop {
        if power::shutting_down() {
            // soft off on USB: stay quiet until the reboot
            if scanning {
                let _ = unsafe { GAPRole_CentralCancelDiscovery() };
            }
            scanning = false;
            Timer::after_secs(1).await;
            continue;
        }
        if !scanning {
            match unsafe { GAPRole_CentralStartDiscovery(DEVDISC_MODE_ALL, 0, 0) } {
                Ok(()) => {
                    scanning = true;
                    failed = false;
                }
                Err(e) if !failed => {
                    log!("Nearby: scan not started ({:?}), retrying", e);
                    failed = true;
                }
                Err(_) => {}
            }
        }
        if with_timeout(Duration::from_secs(1), DISCOVERY_DONE.wait()).await.is_ok() {
            scanning = false;
        }
        expire();
    }
}

/// `near` on the console: `2 near: 24ED -52, 1A2B -70 dBm (1234 reports)`.
pub fn describe(out: &mut impl core::fmt::Write) -> core::fmt::Result {
    let (list, count) = list();
    write!(out, "{} near", count)?;
    for (i, b) in list.iter().flatten().take(12).enumerate() {
        write!(out, "{}{:04X} {}", if i == 0 { ": " } else { ", " }, b.id(), b.rssi())?;
    }
    write!(out, " ({} reports)", reports())
}
