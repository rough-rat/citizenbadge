//! What the badge is doing: the power button (short press) goes to the next mode, the second
//! button (SW9, BOOT) switches between the mode's main view and its submode.
//!
//! | Mode     | Main view | Submode                                     |
//! |----------|-----------|---------------------------------------------|
//! | `Nearby` | eye       | badges nearby (`nearby`)                    |
//! | `Second` | eye (a different one later) | debug info                |
//! | `Sound`  | eye       | yaw, pitch, roll; plays them in both (`tilt`) |
//!
//! SW9 is also the bootloader button, but only while the chip comes out of reset.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use ch58x_hal as hal;
use ch58x_rs_kit::log;
use embassy_time::Timer;
use hal::gpio::Input;
use hal::peripherals::PB22;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Nearby,
    Second,
    Sound,
}

const MODES: [Mode; 3] = [Mode::Nearby, Mode::Second, Mode::Sound];

// Everything here runs in thread mode (one executor): load + store is fine, and the core has no
// atomic read-modify-write.
static MODE: AtomicU8 = AtomicU8::new(0);
static SUBMODE: AtomicBool = AtomicBool::new(false);

pub fn mode() -> Mode {
    MODES[MODE.load(Relaxed) as usize]
}

pub fn submode() -> bool {
    SUBMODE.load(Relaxed)
}

/// Switch to mode `number` (from 1), in its main view or submode. `false` if there is no such mode.
pub fn set(number: u8, submode: bool) -> bool {
    if !(1..=MODES.len() as u8).contains(&number) {
        return false;
    }
    MODE.store(number - 1, Relaxed);
    SUBMODE.store(submode, Relaxed);
    log!("Mode {} ({:?}){}", number, mode(), if submode { ", submode" } else { "" });
    true
}

/// Next mode, starting in its main view.
pub fn next() {
    set((MODE.load(Relaxed) + 1) % MODES.len() as u8 + 1, false);
}

pub fn toggle_submode() {
    set(MODE.load(Relaxed) + 1, !submode());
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
            toggle_submode();
        }
        was_pressed = pressed;
    }
}
