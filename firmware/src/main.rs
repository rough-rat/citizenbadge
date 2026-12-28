//! Firmware for the 40c3 badge (CH582F, 60 x 32 OLED, MSA3S02 accelerometer, LiPo).
//!
//! Power control and the low-battery cutoff (`power`, `battery`), logs on
//! USB CDC, a console over the Nordic UART Service (`console`) with a fake LLM (`chat`), the OLED views (`oled`),
//! modes and the second button (`modes`), sound by orientation (`tilt`), shake detection (`shake`),
//! the accelerometer (`accel`) and ABC melodies on the buzzer (`buzzer`).
//!
//! Pins (from the netlist; the README's pin table had PA4/PB7 swapped):
//!
//! | Pin  | Net            | Use                                                        |
//! |------|----------------|------------------------------------------------------------|
//! | PA5  | PWR_HOLD       | high = keep the LDO on                                     |
//! | PA8  | LED_STA        | status LED, high = on                                      |
//! | PA9  | SPK_A          | buzzer FET Q7 (not fitted: PA9 is TXD1, ROM boot), kept low |
//! | PA10 | SPK_B          | buzzer FET Q8, TMR1 PWM (idle low!)                        |
//! | PA12 | PWR_BTN_N      | power button, low = pressed (internal pull-up)             |
//! | PA13 | OLED_PWR       | Q5: OLED VBAT and the battery divider                      |
//! | PA14 | VBAT_SENSE     | LIPO+ / 2, AIN4                                            |
//! | PB4  | ACC_INT        | MSA3S02 INT1                                               |
//! | PB7  | USB_PRESENT_N  | low = USB present (also UART0 TX on TP1: not used)         |
//! | PB10/11 | USBDM/USBDP | USB (CDC log, bootloader)                                  |
//! | PB12/13 | SDA/SCL     | I2C: OLED 0x3C, accelerometer 0x62                         |
//! | PB22 | BOOT           | second button SW9 (ROM bootloader when held at reset)            |
//!
//! No 32.768 kHz crystal: the BLE stack runs on the internal LSI, calibrated at boot.

#![feature(impl_trait_in_assoc_type)]
#![no_std]
#![no_main]

mod accel;
mod battery;
mod bus;
mod buzzer;
mod chat;
mod console;
mod modes;
mod oled;
mod power;
mod shake;
mod text;
mod tilt;

use core::fmt::Write as _;

use ch58x_hal as hal;
use ch58x_rs_kit::ble_periph::{common_init_named, devinfo_init, nus, peripheral_keep_running, set_advertising_interval, set_connection_parameters};
use ch58x_rs_kit::log;
use ch58x_rs_kit::usb_log::RemoteReset;
use embassy_executor::Spawner;
use embedded_hal::delay::DelayNs;
use hal::ble;
use hal::ble::ffi::*;
use hal::ble::gap::*;
use hal::gpio::{Input, Level, Output, OutputDrive, Pull};
use hal::peripherals;

/// Advertising interval in 0.625 ms units: 800 = 500 ms. Continuous (mains-style) advertising:
/// the badge is meant to be always reachable while on.
const ADV_INTERVAL: u16 = 800;

#[qingke_rt::entry]
fn main() -> ! {
    // Buzzer FETs off before anything else (clock setup, executor): if PA9/PA10 come out of
    // reset or the ROM boot code high, every microsecond is ~190 mA through the coil and R47.
    // GPIO needs no clock; Output has no Drop, so the pins stay low. app_main repeats this.
    {
        use hal::gpio::{Level, Output, OutputDrive};
        let _ = Output::new(unsafe { peripherals::PA9::steal() }, Level::Low, OutputDrive::_5mA);
        let _ = Output::new(unsafe { peripherals::PA10::steal() }, Level::Low, OutputDrive::_5mA);
    }
    // hal's executor: sleeps without losing wake-ups (embassy's arch-riscv32 one stalls USB)
    hal::embassy::Executor::new().run(|spawner| spawner.must_spawn(app_main(spawner)))
}

#[qingke_rt::interrupt]
fn USB() {
    unsafe { hal::usb::on_interrupt() };
}

#[qingke_rt::interrupt]
fn Exception() {
    ch58x_rs_kit::fatal::halt(core::format_args!("CPU exception"))
}

#[embassy_executor::task]
async fn usb_log_task(usb: peripherals::USB) -> ! {
    ch58x_rs_kit::usb_log::run(usb, "40c3 badge", RemoteReset::EspStyle).await
}

#[embassy_executor::task]
async fn app_main(spawner: Spawner) -> ! {
    let mut config = hal::Config::default();
    config.clock.use_pll_60mhz();
    // no 32.768 kHz crystal on this board (PA10/PA11 are GPIOs)
    config.clock.clock32ksrc = hal::sysctl::Clock32KSrc::LSI;
    let p = hal::init(config);

    // --- power first: hold the LDO on if the button switched us on ---------------------------
    let button = Input::new(p.PA12, Pull::Up);
    let hold = Output::new(p.PA5, Level::Low, OutputDrive::_5mA);
    let vbat = Output::new(p.PA13, Level::Low, OutputDrive::_5mA); // OLED VBAT + divider off
    let led = Output::new(p.PA8, Level::Low, OutputDrive::_5mA);
    // buzzer FETs off (R25/R48 pull the gates down anyway)
    let _ = Output::new(p.PA9, Level::Low, OutputDrive::_5mA); // no Drop: the pin stays as configured
    let _ = Output::new(p.PA10, Level::Low, OutputDrive::_5mA); // no Drop: the pin stays as configured
    hal::delay::CycleDelay.delay_us(50); // internal pull-up on PA12
    let pressed = button.is_low();
    let usb_pin = Input::new(p.PB7, Pull::None); // R51 pull-up, Q9 pulls low on VBUS
    let usb = power::usb_present_at_boot(&usb_pin);
    power::init(hold, vbat, led);
    // Charging boot (USB, no button): don't hold, so unplugging switches the badge off again.
    // Anything else (button, or a reset while running on battery) keeps it on.
    power::set_hold(pressed || !usb);

    hal::embassy::init();

    // --- logs: USB CDC only (buffered until a terminal opens the port) ------------------------
    ch58x_rs_kit::logger::init_usb();
    spawner.must_spawn(usb_log_task(p.USB));
    ch58x_rs_kit::fatal::set_safe_state_hook(power::safe_state);

    log!("\n\n40c3 badge firmware {}", env!("CARGO_PKG_VERSION"));
    log!("Reset cause: {}{}", hal::wdog::reset_cause().name(),
        if ch58x_rs_kit::power::woken_by_button() { ", woken from sleep by the button" } else { "" });
    log!(
        "Start: button {}, USB {} -> {}",
        if pressed { "pressed" } else { "released" },
        if usb { "present" } else { "absent" },
        if power::holding() { "on (PWR_HOLD set)" } else { "charging boot (off when unplugged)" }
    );
    spawner.must_spawn(power::usb_monitor(usb_pin));
    spawner.must_spawn(buzzer::player());

    match ble::calibrate_lsi() {
        Ok(hz) => { log!("LSI calibrated: {} Hz", hz); }
        Err(e) => { log!("LSI calibration failed: {:?} (BLE timing may be off)", e); }
    }

    // --- battery check before anything else draws power --------------------------------------
    battery::init(p.ADC, p.PA14);
    if power::holding() && !usb && !battery::boot_check().await {
        log!("Battery too low to start (< {} mV)", battery::BOOT_MIN_MV);
        battery::low_battery_signal().await;
        power::shutdown(power::Reason::LowBatteryAtBoot).await;
    }
    spawner.must_spawn(power::button_task(button));
    spawner.must_spawn(battery::monitor());
    spawner.must_spawn(power::auto_off_task());

    // --- I2C: OLED and accelerometer ----------------------------------------------------------
    let mut i2c_config = hal::i2c::Config::default();
    i2c_config.frequency = hal::prelude::Hertz::from_raw(400_000);
    bus::init(hal::i2c::I2c::new(p.I2C, p.PB13, p.PB12, i2c_config));
    log!(
        "I2C: OLED 0x{:02x} {}, accelerometer 0x{:02x} {}",
        oled::ADDR, if bus::probe(oled::ADDR).await { "answers" } else { "missing" },
        accel::ADDR, if bus::probe(accel::ADDR).await { "answers" } else { "missing" },
    );
    accel::start().await;
    spawner.must_spawn(accel::tap_task(Input::new(p.PB4, Pull::None))); // INT1 is push-pull
    spawner.must_spawn(oled::display_task());
    spawner.must_spawn(tilt::task());
    spawner.must_spawn(shake::task());
    spawner.must_spawn(modes::button_task(Input::new(p.PB22, Pull::Up)));

    // --- BLE: peripheral with the Nordic UART Service and the Battery Service ----------------
    let mac = hal::isp::get_mac_address();
    let mut name = text::Line::<20>::new();
    let _ = write!(name, "40c3-{:02X}{:02X}", mac[1], mac[0]);
    log!("BLE: {} at {}, lib {}", name.as_str(), ble::MacAddress::from_raw(mac), ble::lib_version());

    let mut ble_config = ble::Config::default();
    ble_config.pa_config = None;
    ble_config.use_factory_mac_address();
    let (task_id, events) = ble::init(ble_config).unwrap();
    unsafe {
        common_init_named(name.as_str());
        // Automatic 2M PHY negotiation establishes a link but stalls ATT on the CH582
        // (artsywatch, cyberlamp, muzg). Stay on 1M.
        let phy = GAP_PHY_BIT_LE_1M as u8;
        let _ = GAPRole_SetParameter(GAPROLE_PHY_TX_SUPPORTED, 1, &phy as *const _ as _);
        let _ = GAPRole_SetParameter(GAPROLE_PHY_RX_SUPPORTED, 1, &phy as *const _ as _);
        devinfo_init();
        ch58x_rs_kit::ble_periph::battery_service::battery_init();
        nus::init();
    }
    set_advertising_interval(ADV_INTERVAL);
    set_connection_parameters(12, 24, 0); // 15..30 ms, responsive console
    spawner.must_spawn(chat::idle_task());
    spawner.must_spawn(console::console(console::Info { name, mac, reset_cause: hal::wdog::reset_cause() }));

    // Reset when the firmware hangs (0.56 s at 60 MHz, fed by the executor). On battery a reset
    // usually switches the badge off (PA5 floats during reset).
    hal::wdog::enable();

    peripheral_keep_running(spawner, task_id, events, hal::rtc::Rtc {}).await
}
