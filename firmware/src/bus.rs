//! The I2C bus (PB13 SCL, PB12 SDA, R45/R46 4.7k to VDD): OLED at 0x3C, MSA3S02 at 0x62.
//!
//! Blocking transfers behind an async mutex: one user at a time, without masking interrupts
//! (a full OLED frame takes a few ms at 400 kHz; BLE keeps running).

use ch58x_hal as hal;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::{Mutex, MutexGuard};
use hal::i2c::I2c;
use hal::peripherals::I2C;

pub type Bus = I2c<'static, I2C>;
pub use hal::i2c::Error;

static BUS: Mutex<CriticalSectionRawMutex, Option<Bus>> = Mutex::new(None);

pub fn init(bus: Bus) {
    if let Ok(mut b) = BUS.try_lock() {
        *b = Some(bus);
    }
}

pub struct Guard(MutexGuard<'static, CriticalSectionRawMutex, Option<Bus>>);

impl Guard {
    pub fn bus(&mut self) -> &mut Bus {
        self.0.as_mut().expect("I2C bus not initialised")
    }

    /// `None` before [`init`] (e.g. a shutdown during the start-up battery check).
    pub fn try_bus(&mut self) -> Option<&mut Bus> {
        self.0.as_mut()
    }
}

pub async fn lock() -> Guard {
    Guard(BUS.lock().await)
}

/// Whether a device answers at `addr` (one-byte read).
pub async fn probe(addr: u8) -> bool {
    let mut g = lock().await;
    let mut b = [0u8];
    g.bus().blocking_read(addr, &mut b).is_ok()
}
