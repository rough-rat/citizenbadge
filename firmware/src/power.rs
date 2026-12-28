//! Power control: PWR_HOLD (PA5), the power button (PA12), USB presence (PB7), the
//! OLED/battery-divider supply switch (PA13), and shutdown.
//!
//! # How the badge is powered (see the project README)
//!
//! The 3.3 V LDO is enabled by any of: the power button (held), VBUS (USB plugged in), or
//! PWR_HOLD driven high by the MCU. So:
//!
//! - **Button power-on:** the firmware sets PWR_HOLD as soon as it runs; the badge then stays on
//!   after the button is released.
//! - **USB plug-in while off:** the badge boots without the button. It does *not* set PWR_HOLD
//!   ("charging boot"), so unplugging switches it off again. A short button press while on USB
//!   sets PWR_HOLD, i.e. switches the badge on for real.
//! - **Off:** PWR_HOLD low. On battery the LDO turns off as soon as the button is released. On
//!   USB the LDO stays on (VBUS through D6): the firmware then idles in "soft off" until USB is
//!   removed (power goes) or the button is pressed (reboot = switch on).
//!
//! # USB presence
//!
//! USB_PRESENT_N (PB7): Q9 pulls it low while VBUS is present, R51 (47k to VDD) pulls it high
//! otherwise. PB7 is also UART0 TX (TP1 "UART_DBG"), but the firmware doesn't log there: it is
//! only an input. Logs go to USB CDC.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use ch58x_hal as hal;
use ch58x_rs_kit::log;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::{Duration, Instant, Timer};
use hal::gpio::{Input, Output};
use hal::peripherals::{PA12, PA13, PA5, PA8, PB7};

/// Hold time of the power button that switches the badge off.
pub const OFF_HOLD: Duration = Duration::from_millis(800);
/// The badge switches itself off this long after it was started or a button was last pressed.
const AUTO_OFF: Duration = Duration::from_secs(5 * 3600);
/// USB presence poll period.
const USB_POLL: Duration = Duration::from_millis(20);

static HOLD_PIN: Mutex<CriticalSectionRawMutex, RefCell<Option<Output<'static, PA5>>>> =
    Mutex::new(RefCell::new(None));
static VBAT_PIN: Mutex<CriticalSectionRawMutex, RefCell<Option<Output<'static, PA13>>>> =
    Mutex::new(RefCell::new(None));
static LED_PIN: Mutex<CriticalSectionRawMutex, RefCell<Option<Output<'static, PA8>>>> =
    Mutex::new(RefCell::new(None));

/// PWR_HOLD is driven high.
static HOLDING: AtomicBool = AtomicBool::new(false);
/// USB (VBUS) present, debounced.
static USB: AtomicBool = AtomicBool::new(false);
/// The display wants OLED_VBAT on (on USB only for a while, see `oled`).
static VBAT_FOR_DISPLAY: AtomicBool = AtomicBool::new(false);
/// A battery measurement wants OLED_VBAT on (it also powers the R49/R50 divider).
static VBAT_FOR_MEASUREMENT: AtomicBool = AtomicBool::new(false);
/// When a button was last pressed, in seconds since the start.
static LAST_USE: AtomicU32 = AtomicU32::new(0);
/// [`shutdown`] has started: nothing may switch anything back on.
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug)]
pub enum Reason {
    /// Power button held for [`OFF_HOLD`].
    Button,
    /// Battery below the runtime cutoff, see `battery`.
    LowBattery,
    /// Battery below the start-up threshold, see `battery`.
    LowBatteryAtBoot,
    /// Not used for [`AUTO_OFF`].
    AutoOff,
}

impl Reason {
    pub fn name(self) -> &'static str {
        match self {
            Reason::Button => "power button",
            Reason::LowBattery => "battery low",
            Reason::LowBatteryAtBoot => "battery too low to start",
            Reason::AutoOff => "auto off",
        }
    }
}

pub fn holding() -> bool {
    HOLDING.load(Relaxed)
}

pub fn usb_present() -> bool {
    USB.load(Relaxed)
}

pub fn shutting_down() -> bool {
    SHUTTING_DOWN.load(Relaxed)
}

/// Power button level, read directly (the button task owns the pin): `true` = pressed.
pub fn button_pressed() -> bool {
    let pa = unsafe { &*hal::pac::GPIOA::PTR };
    pa.pin().read().bits() & (1 << 12) == 0
}

/// Drive PWR_HOLD.
pub fn set_hold(on: bool) {
    HOLD_PIN.lock(|p| {
        if let Some(pin) = p.borrow_mut().as_mut() {
            if on {
                pin.set_high()
            } else {
                pin.set_low()
            }
        }
    });
    HOLDING.store(on, Relaxed);
}

pub fn led(on: bool) {
    LED_PIN.lock(|p| {
        if let Some(pin) = p.borrow_mut().as_mut() {
            if on {
                pin.set_high()
            } else {
                pin.set_low()
            }
        }
    });
}

/// Whether OLED_VBAT (Q5) is switched on.
pub fn vbat_is_on() -> bool {
    VBAT_PIN.lock(|p| p.borrow().as_ref().map(|pin| pin.is_set_high()).unwrap_or(false))
}

fn update_vbat() {
    let on = VBAT_FOR_MEASUREMENT.load(Relaxed) || VBAT_FOR_DISPLAY.load(Relaxed);
    VBAT_PIN.lock(|p| {
        if let Some(pin) = p.borrow_mut().as_mut() {
            if on {
                pin.set_high()
            } else {
                pin.set_low()
            }
        }
    });
}

/// OLED_VBAT for the display. The caller (`oled`) keeps the panel's power sequence, and
/// switches it off after a while on USB.
pub fn set_vbat_for_display(on: bool) {
    VBAT_FOR_DISPLAY.store(on && !shutting_down(), Relaxed);
    update_vbat();
}

/// OLED_VBAT for a battery measurement (the panel stays as it is; "VBAT on, display off" is a
/// legal state). Allowed briefly while charging too.
pub fn set_vbat_for_measurement(on: bool) {
    VBAT_FOR_MEASUREMENT.store(on, Relaxed);
    update_vbat();
}

/// Hand the pins over. Call right after `hal::init`; `hold` from [`boot_hold_decision`].
pub fn init(hold: Output<'static, PA5>, vbat: Output<'static, PA13>, led: Output<'static, PA8>) {
    HOLD_PIN.lock(|p| *p.borrow_mut() = Some(hold));
    VBAT_PIN.lock(|p| *p.borrow_mut() = Some(vbat));
    LED_PIN.lock(|p| *p.borrow_mut() = Some(led));
}

// ---------------------------------------------------------------------------------------------
// USB presence

/// USB presence at boot (PB7 low = present; R51 is the pull-up).
pub fn usb_present_at_boot(pin: &Input<'static, PB7>) -> bool {
    let present = pin.is_low();
    USB.store(present, Relaxed);
    present
}

/// Tracks USB presence (debounced: two equal samples).
#[embassy_executor::task]
pub async fn usb_monitor(pin: Input<'static, PB7>) -> ! {
    let mut last = usb_present();
    loop {
        Timer::after(USB_POLL).await;
        let now = pin.is_low();
        if now == last && now != USB.load(Relaxed) {
            USB.store(now, Relaxed);
            if now {
                crate::oled::wake();
                log!("USB connected");
            } else {
                log!("USB disconnected{}", if holding() { "" } else { ": not switched on, power goes now" });
            }
        }
        last = now;
    }
}

/// USB device D+ pull-up on or off (a physical attach / detach; embassy-usb sees a new bus
/// reset on attach).
///
/// Why (feature `usblc6-workaround`, boards before rev 1.1): the D+ pull-up (3.3 V, internal) back-feeds VBUS through the USBLC6-2P6's steering diode
/// (I/O -> its VBUS pin), ~2.1 V measured with no cable. VBUS feeds U5 EN through D6, so the LDO
/// can't switch off while the USB device is attached. Registers as in ch58x-hal `usb.rs`
/// (`Bus::enable` / `disable`), controller USB (PB10/PB11).
pub fn usb_attach(on: bool) {
    const R8_USB_CTRL: *mut u8 = 0x4000_8000 as *mut u8;
    const R8_UDEV_CTRL: *mut u8 = 0x4000_8001 as *mut u8;
    const R16_PIN_ANALOG_IE: *mut u16 = 0x4000_101A as *mut u16;
    const RB_UC_DEV_PU_EN: u8 = 0x20;
    const RB_UD_PD_DIS: u8 = 0x80;
    const RB_UD_PORT_EN: u8 = 0x01;
    const USB_ANALOG_IE: u16 = 0x80 | 0x40; // RB_PIN_USB_IE | RB_PIN_USB_DP_PU
    critical_section::with(|_| unsafe {
        if on {
            R16_PIN_ANALOG_IE.write_volatile(R16_PIN_ANALOG_IE.read_volatile() | USB_ANALOG_IE);
            R8_UDEV_CTRL.write_volatile(RB_UD_PD_DIS | RB_UD_PORT_EN);
            R8_USB_CTRL.write_volatile(R8_USB_CTRL.read_volatile() | RB_UC_DEV_PU_EN);
        } else {
            R8_USB_CTRL.write_volatile(R8_USB_CTRL.read_volatile() & !RB_UC_DEV_PU_EN);
            R8_UDEV_CTRL.write_volatile(0); // port off, internal pull-downs on: D+/D- low
            R16_PIN_ANALOG_IE.write_volatile(R16_PIN_ANALOG_IE.read_volatile() & !USB_ANALOG_IE);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Button

/// Power button: hold [`OFF_HOLD`] to switch off; a short press while on USB without PWR_HOLD
/// switches the badge on (it then stays on after unplugging). Every short press also goes
/// to the next mode.
#[embassy_executor::task]
pub async fn button_task(button: Input<'static, PA12>) -> ! {
    let poll = Duration::from_millis(20);
    // The press that switched the badge on may still be held: arm after it is released,
    // or a long power-on press would switch the badge off again.
    while button.is_low() {
        Timer::after(poll).await;
    }
    loop {
        while button.is_high() {
            Timer::after(poll).await;
        }
        let pressed = Instant::now();
        while button.is_low() && pressed.elapsed() < OFF_HOLD {
            Timer::after(poll).await;
        }
        if shutting_down() {
            continue; // shutdown() handles the button itself
        }
        let held = pressed.elapsed();
        if held >= OFF_HOLD {
            shutdown(Reason::Button).await;
        } else if held >= Duration::from_millis(40) {
            if !holding() {
                set_hold(true);
                log!("Button: switched on (stays on after unplugging USB)");
            } else {
                log!("Button: short press ({} ms)", held.as_millis());
            }
            crate::modes::next();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Shutdown

/// The badge is being used: count [`AUTO_OFF`] from now.
pub fn restart_auto_off() {
    LAST_USE.store(Instant::now().as_secs() as u32, Relaxed);
}

/// Switches the badge off after [`AUTO_OFF`] without a button press. Also on USB (soft off), where
/// it lets the charger finish.
#[embassy_executor::task]
pub async fn auto_off_task() {
    loop {
        let off_at = Instant::from_secs(LAST_USE.load(Relaxed) as u64) + AUTO_OFF;
        if Instant::now() >= off_at {
            break;
        }
        Timer::at(off_at).await;
    }
    if !shutting_down() {
        shutdown(Reason::AutoOff).await;
    }
}

/// Switch the badge off. Order (README "Battery sensing"): display off → OLED_VBAT off →
/// display power-down delay → PWR_HOLD low.
///
/// On battery the supply goes once the button is released. If the badge is still running
/// after that on battery (LDO didn't switch off, or a debug probe powers VDD), it blinks the
/// LED twice and sleeps (kit `sleep_until_pressed`) until the button reboots it. On USB it
/// stays in "soft off" (display off, not advertising) until the power goes or the button is
/// pressed, which reboots it (on).
pub async fn shutdown(reason: Reason) -> ! {
    if !shutting_down() {
        SHUTTING_DOWN.store(true, Relaxed);
        log!("Shutdown: {}", reason.name());
    }
    crate::buzzer::stop();
    crate::buzzer::force_off();
    crate::oled::power_down().await; // display off, VBAT off, 100 ms
    set_vbat_for_display(false);
    set_vbat_for_measurement(false);
    led(false);
    Timer::after_millis(30).await; // let the log out (it is lost while detached)
    if cfg!(feature = "usblc6-workaround") {
        usb_attach(false); // or VBUS stays at ~2.1 V and keeps the LDO on, see usb_attach
    }
    set_hold(false);

    // on battery the power goes when the button is released
    while button_pressed() {
        Timer::after_millis(20).await;
    }
    Timer::after_millis(500).await;

    if !usb_present() {
        // On battery the LDO should be off by now. Still running means something keeps U5 EN
        // high (or a debug probe powers VDD). Don't idle at mA: sleep (uA) until the button.
        log!("Still powered on battery: LDO did not switch off (EN held? probe?), deep sleep");
        usb_attach(false); // no D+ pull-up while asleep
        let _ = crate::accel::suspend().await;
        for _ in 0..2 {
            // marker for bench testing: two short blinks = this path
            led(true);
            Timer::after_millis(60).await;
            led(false);
            Timer::after_millis(140).await;
        }
        Timer::after_millis(30).await; // let the log out
        use ch58x_rs_kit::power::{sleep_until_pressed, PinSleep::PullDown, Port::A};
        // the safe-state hook (run first) disables the watchdog and drives these low;
        // then they become inputs with pull-down for the sleep
        sleep_until_pressed(
            (A, 12),
            &[(A, 5, PullDown), (A, 13, PullDown), (A, 9, PullDown), (A, 10, PullDown), (A, 8, PullDown)],
        );
    }

    if cfg!(feature = "usblc6-workaround") {
        usb_attach(true); // real USB: logs again
        Timer::after_millis(500).await; // host enumerates
    }
    log!("Still powered (USB): soft off, press the button to switch on");
    ch58x_rs_kit::ble_periph::set_advertising(false);
    loop {
        Timer::after_millis(20).await;
        if button_pressed() {
            Timer::after_millis(40).await; // debounce
            if button_pressed() {
                log!("Button: rebooting (switch on)");
                Timer::after_millis(30).await;
                // the button is still held after the reset: the new boot sets PWR_HOLD
                unsafe { hal::soft_reset() }
            }
        }
    }
}

/// Fatal error: everything that draws power or makes noise off, and PWR_HOLD released, so on
/// battery the badge switches off instead of hanging with the cell connected (on USB the
/// watchdog resets it). Runs with interrupts disabled; peripherals are stolen (normal code never
/// runs again).
///
/// The kit also runs this hook before jumping into the ROM USB bootloader (CDC reset, `boot`
/// command). The bootloader doesn't feed the watchdog, so it is switched off here; otherwise
/// the chip resets out of the bootloader after 0.56 s. Consequence: after a fatal error on USB
/// the badge stays halted (no watchdog reset) until it is unplugged or reset.
///
/// Note: the kit's fatal handler then writes its report to UART0 on PB7. With USB present that
/// drives PB7 against Q9 while halted; avoiding it needs a kit change.
pub fn safe_state() {
    use hal::gpio::{Level, OutputDrive};
    use hal::peripherals as p;
    let sys = unsafe { &*hal::pac::SYS::PTR };
    hal::safe_modify(sys.rst_wdog_ctrl(), |_, w| w.wdog_rst_en().clear_bit());
    crate::buzzer::force_off();
    // All revisions: detaches from the host before halting or entering the bootloader. Boards with
    // the USBLC6 also need it for the LDO to switch off, see usb_attach.
    usb_attach(false);
    // Output has no Drop: the pins stay as configured
    let _ = (
        Output::new(unsafe { p::PA13::steal() }, Level::Low, OutputDrive::_5mA), // OLED_VBAT
        Output::new(unsafe { p::PA9::steal() }, Level::Low, OutputDrive::_5mA),  // buzzer A
        Output::new(unsafe { p::PA10::steal() }, Level::Low, OutputDrive::_5mA), // buzzer B
        Output::new(unsafe { p::PA8::steal() }, Level::Low, OutputDrive::_5mA),  // LED
        Output::new(unsafe { p::PA5::steal() }, Level::Low, OutputDrive::_5mA),  // PWR_HOLD
    );
}
