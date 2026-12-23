//! LiPo voltage and the low-battery cutoff.
//!
//! VBAT_SENSE (PA14, AIN4) is OLED_VBAT / 2 (R49/R50, 47k/47k, C49 100 nF). OLED_VBAT is LIPO+
//! switched by Q5 (PA13), so a measurement switches PA13 on for a moment when the display has it
//! off (see `power::set_vbat_for_measurement`).
//!
//! Requirements (README, "Battery sensing" and review decision 2):
//!
//! - The badge must be off below [`CUTOFF_MV`] (3.6 V): the OLED's VBAT is specified down to
//!   3.5 V only, and it comes straight from the cell.
//! - Start-up check: refuse to start below [`BOOT_MIN_MV`]. It is higher than the cutoff
//!   (hysteresis): a cell that was cut off under load recovers by some 50–100 mV at rest, and
//!   must not be allowed to start, sag and cut off again right away.
//! - Runtime: [`monitor`] measures every [`PERIOD`] ([`PERIOD_LOW`] once below [`WARN_MV`]).
//!   [`CUTOFF_COUNT`] consecutive readings below the cutoff switch the badge off, so a single
//!   reading taken during a load peak does not. Readings wait while the buzzer plays (≤ 10 s).
//! - No cutoff while USB is present: the badge runs from USB and the cell charges. The display,
//!   which runs from the cell, stays off below the cutoff ([`display_allowed`]). On USB the cell
//!   is measured once a minute (every [`PERIOD_LOW`] once low).
//! - Feature `usblc6-workaround` (boards before rev 1.1): USB detection can't be trusted there,
//!   so the cutoff applies on USB too (soft off), see `monitor`.
//!
//! Accuracy: VINTA (the ADC reference, 1.05 V) is ±1.5 %, about ±55 mV at 3.6 V, plus ADC
//! offset and divider tolerance. The 3.6 V cutoff leaves 100 mV to the OLED's 3.5 V minimum.
//! Calibrate per board with [`CAL_SCALE_PPM`] / [`CAL_OFFSET_MV`] (the `bat` console command
//! prints the raw ADC code next to the voltage).

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use ch58x_hal as hal;
use ch58x_rs_kit::log;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Instant, Timer};
use hal::adc::{Adc, Config as AdcConfig};
use hal::peripherals::{ADC, PA14};

use crate::power;

/// Runtime cutoff: below this the badge switches off.
pub const CUTOFF_MV: u32 = 3600;
/// The badge does not start on battery below this.
pub const BOOT_MIN_MV: u32 = 3700;
/// Below this the battery is reported as low and measured more often.
pub const WARN_MV: u32 = 3700;
/// Consecutive readings below [`CUTOFF_MV`] that switch the badge off.
const CUTOFF_COUNT: u32 = 3;
const PERIOD: Duration = Duration::from_secs(5);
const PERIOD_LOW: Duration = Duration::from_secs(2);
const PERIOD_USB: Duration = Duration::from_secs(60);
/// After switching OLED_VBAT on: Q5 turn-on, C8 (10 uF) charge, and the divider's RC
/// (23.5 kOhm source x 100 nF = 2.4 ms; 20 ms is >8 time constants).
const SETTLE: Duration = Duration::from_millis(20);

/// Per-board calibration: battery_mv = nominal_mv * CAL_SCALE_PPM / 1e6 + CAL_OFFSET_MV.
pub const CAL_SCALE_PPM: i32 = 1_000_000;
pub const CAL_OFFSET_MV: i32 = 0;

/// Readings are postponed while the buzzer plays (~150 mA peak sags the cell), at most this
/// many monitor ticks (250 ms each): a long tune can't hold off the cutoff.
const MAX_POSTPONE_TICKS: u32 = 40;

/// Latest battery voltage in mV (0 before the first measurement).
static LAST_MV: AtomicU32 = AtomicU32::new(0);

pub fn last_mv() -> u32 {
    LAST_MV.load(Relaxed)
}

/// The cell may supply the display (OLED VBAT). On battery the cutoff takes care of it; on USB,
/// where there is no cutoff, a cell below it (or not measured yet) must only charge.
pub fn display_allowed() -> bool {
    cfg!(feature = "no-battery-cutoff") || !power::usb_present() || last_mv() >= CUTOFF_MV
}

static SENSE: Mutex<CriticalSectionRawMutex, Option<(ADC, PA14)>> = Mutex::new(None);

pub fn init(adc: ADC, pin: PA14) {
    // nothing can hold the lock yet
    if let Ok(mut s) = SENSE.try_lock() {
        *s = Some((adc, pin));
    }
}

#[derive(Clone, Copy)]
pub struct Reading {
    /// Averaged 12-bit ADC code.
    pub raw: u32,
    /// Battery voltage, calibrated.
    pub mv: u32,
}

/// Battery voltage from the averaged ADC code. PGA gain 1/2 (input range up to 3.15 V; the pin
/// sees at most 4.28 V / 2 = 2.14 V): pin_mV = code * 1050 / 1024 - 1050 (CH583 datasheet,
/// same formula as `Adc::read_as_millivolts`). Divider 1/2.
pub fn raw_to_mv(raw: u32) -> u32 {
    let pin_mv = raw as i32 * 1050 / 1024 - 1050;
    let nominal = pin_mv * 2;
    let mv = (nominal as i64 * CAL_SCALE_PPM as i64 / 1_000_000) as i32 + CAL_OFFSET_MV;
    mv.max(0) as u32
}

/// Measure the battery. Takes ~20 ms when OLED_VBAT was off, well under 1 ms otherwise.
pub async fn measure() -> Option<Reading> {
    let mut sense = SENSE.lock().await;
    let (adc, pin) = sense.as_mut()?;
    let was_on = power::vbat_is_on();
    power::set_vbat_for_measurement(true);
    if !was_on {
        Timer::after(SETTLE).await;
    }
    let raw = {
        // input buffer on (default config): the divider's 23.5 kOhm needs no sampling time
        let mut adc = Adc::new(&mut *adc, AdcConfig::default());
        let _ = adc.read(pin); // dummy conversion (sample-and-hold settles from C49)
        let mut sum = 0u32;
        for _ in 0..16 {
            sum += adc.read(pin) as u32;
        }
        (sum + 8) / 16
    }; // ADC powered off here
    power::set_vbat_for_measurement(false);
    let mv = raw_to_mv(raw);
    LAST_MV.store(mv, Relaxed);
    ch58x_rs_kit::ble_periph::battery_service::set_battery(mv as u16, percent(mv));
    Some(Reading { raw, mv })
}

/// Rough LiPo state of charge from the voltage (under the badge's light load), in percent.
/// 0 % is the cutoff.
pub fn percent(mv: u32) -> u8 {
    const CURVE: [(u32, u32); 8] = [
        (3600, 0), (3700, 10), (3750, 25), (3800, 40), (3900, 60), (4000, 75), (4100, 90), (4200, 100),
    ];
    if mv <= CURVE[0].0 {
        return 0;
    }
    for w in CURVE.windows(2) {
        let ((v0, p0), (v1, p1)) = (w[0], w[1]);
        if mv <= v1 {
            return (p0 + (mv - v0) * (p1 - p0) / (v1 - v0)) as u8;
        }
    }
    100
}

/// Start-up check on battery: `false` when the badge must not start.
pub async fn boot_check() -> bool {
    let Some(first) = measure().await else {
        log!("Battery: ADC not initialised, skipping the start-up check");
        return true;
    };
    Timer::after_millis(10).await;
    let second = measure().await.unwrap_or(first);
    let mv = (first.mv + second.mv) / 2;
    LAST_MV.store(mv, Relaxed);
    log!("Battery at start-up: {} mV ({}%), raw {}, minimum {} mV", mv, percent(mv), second.raw, BOOT_MIN_MV);
    if mv >= BOOT_MIN_MV {
        return true;
    }
    if cfg!(feature = "no-battery-cutoff") {
        log!("Battery below the start-up minimum, starting anyway (feature no-battery-cutoff)");
        return true;
    }
    false
}

/// Low battery at start-up: blink the status LED three times (the OLED is not powered for this).
pub async fn low_battery_signal() {
    for _ in 0..3 {
        power::led(true);
        Timer::after_millis(150).await;
        power::led(false);
        Timer::after_millis(250).await;
    }
}

/// Runtime battery monitoring and cutoff, see module docs.
#[embassy_executor::task]
pub async fn monitor() -> ! {
    let mut below = 0u32;
    let mut last_usb = None;
    let mut next = Instant::now();
    let mut last_log = Instant::from_ticks(0);
    let mut postponed = 0u32;
    loop {
        Timer::after_millis(250).await;
        if power::shutting_down() {
            continue;
        }
        let usb = power::usb_present();
        let usb_changed = last_usb != Some(usb);
        last_usb = Some(usb);
        if !usb_changed && Instant::now() < next {
            continue;
        }
        if crate::buzzer::is_playing() && postponed < MAX_POSTPONE_TICKS {
            postponed += 1;
            continue;
        }
        postponed = 0;
        let Some(r) = measure().await else { continue };

        // With `usblc6-workaround` the cutoff applies on USB too. On those boards
        // USB_PRESENT_N can't be trusted: with no cable, the
        // USB D+ pull-up back-feeds VBUS to ~2.1 V through the USBLC6 (see power::usb_attach),
        // enough to switch Q9 on, and the badge then ran a cell down to 2.5 V "on USB".
        // On real USB a shutdown is a soft off (VBUS keeps the LDO on); the cell reads high
        // while charging, so this only triggers for a deeply discharged cell (pre-charge), where
        // the OLED's VBAT is out of spec anyway.
        if r.mv < CUTOFF_MV && (!usb || cfg!(feature = "usblc6-workaround")) {
            below += 1;
            log!("Battery {} mV: below the {} mV cutoff ({}/{}){}", r.mv, CUTOFF_MV, below, CUTOFF_COUNT,
                if usb { ", USB detected" } else { "" });
            if below >= CUTOFF_COUNT {
                if cfg!(feature = "no-battery-cutoff") {
                    log!("Battery empty, staying on (feature no-battery-cutoff)");
                    below = 0;
                } else {
                    power::shutdown(power::Reason::LowBattery).await;
                }
            }
        } else {
            below = 0;
            if usb {
                log!("Battery (charging, reads high): {} mV, raw {}", r.mv, r.raw);
            } else if usb_changed || last_log.elapsed() >= Duration::from_secs(60) || r.mv < WARN_MV {
                log!("Battery {} mV ({}%){}", r.mv, percent(r.mv), if r.mv < WARN_MV { ", low" } else { "" });
                last_log = Instant::now();
            }
        }
        next = Instant::now()
            + if r.mv < WARN_MV {
                PERIOD_LOW
            } else if usb {
                PERIOD_USB
            } else {
                PERIOD
            };
    }
}
