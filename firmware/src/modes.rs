//! What the badge is doing: the power button (short press) goes to the next mode, the second
//! button (SW9, BOOT) goes through the views of the mode.
//!
//! | Mode    | Views                                                                       |
//! |---------|-----------------------------------------------------------------------------|
//! | `Main`  | a random eye, confused while the badge is shaken (`shake`)                  |
//! | `Audio` | music eye; yaw, pitch, roll. Plays them in both (`tilt`)                    |
//! | `Info`  | debug info; link to the project; the rat                                    |
//!
//! SW9 is also the bootloader button, but only while the chip comes out of reset.

use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

use ch58x_hal as hal;
use ch58x_rs_kit::log;
use embassy_time::Timer;
use hal::gpio::Input;
use hal::peripherals::PB22;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Main,
    Audio,
    Info,
}

const MODES: [Mode; 3] = [Mode::Main, Mode::Audio, Mode::Info];

// Everything here runs in thread mode (one executor): load + store is fine, and the core has no
// atomic read-modify-write.
static MODE: AtomicU8 = AtomicU8::new(0);
/// From 0, always below [`views`] of the mode.
static VIEW: AtomicU8 = AtomicU8::new(0);

pub fn mode() -> Mode {
    MODES[MODE.load(Relaxed) as usize]
}

/// The mode's current view, from 0.
pub fn view() -> u8 {
    VIEW.load(Relaxed)
}

/// Number of views of a mode.
const fn views(mode: Mode) -> u8 {
    match mode {
        Mode::Main => 1,
        Mode::Audio => 2,
        Mode::Info => 3,
    }
}

/// Switch to mode `number` and its view `view` (both from 1). `false` if there is no such mode or view.
///
/// Every short button press ends up here, so it also restarts the auto-off time and
/// wakes the display.
pub fn set(number: u8, view: u8) -> bool {
    let Some(&mode) = MODES.get(number.wrapping_sub(1) as usize) else { return false };
    if !(1..=views(mode)).contains(&view) {
        return false;
    }
    crate::power::restart_auto_off();
    crate::oled::wake();
    MODE.store(number - 1, Relaxed);
    VIEW.store(view - 1, Relaxed);
    log!("Mode {} ({:?}), view {}", number, mode, view);
    true
}

/// Next mode, starting in its first view.
pub fn next() {
    set((MODE.load(Relaxed) + 1) % MODES.len() as u8 + 1, 1);
}

/// Next view of the mode. Does nothing visible if it has only one.
pub fn next_view() {
    set(MODE.load(Relaxed) + 1, (view() + 1) % views(mode()) + 1);
}

/// The second button, low = pressed.
#[embassy_executor::task]
pub async fn button_task(button: Input<'static, PB22>) -> ! {
    let mut was_pressed = true; // held since before the start: wait for the release
    loop {
        Timer::after_millis(20).await;
        let mut pressed = button.is_low();
        if pressed != was_pressed {
            Timer::after_millis(20).await; // debounce
            pressed = button.is_low();
        }
        if pressed && !was_pressed && !crate::power::shutting_down() {
            next_view();
        }
        was_pressed = pressed;
    }
}
