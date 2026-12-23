//! MSA3S02 3-axis accelerometer at I2C 0x62, INT1 on PB4 (ACC_INT).
//! Ported from the XVY laptop badge (`44_XVY/2026/laptopbadge/_CODE/fw2/src/accel.rs`).
//!
//! Register map from the MEMSensing MSA3S02 datasheet Ver. 1.0. The part powers up in suspend
//! mode, so nothing is measured until [`init`] has run. INT1 is push-pull, configured active
//! high here (reset default is active low).

use ch58x_hal as hal;
use ch58x_rs_kit::log;
use embassy_time::Timer;
use hal::gpio::Input;
use hal::peripherals::PB4;

use crate::bus::{self, Error};

pub const ADDR: u8 = 0x62;
pub const PART_ID: u8 = 0x13;

mod reg {
    pub const PARTID: u8 = 0x01;
    pub const ACC_X_LSB: u8 = 0x02;
    pub const MOTION_INT: u8 = 0x09;
    pub const RANGE: u8 = 0x0F;
    pub const ODR: u8 = 0x10;
    pub const POWER_MODE: u8 = 0x11;
    pub const INT_SET_0: u8 = 0x16;
    pub const INT_MAP_0: u8 = 0x19;
    pub const INT_CONFIG: u8 = 0x20;
    pub const INT_LATCH: u8 = 0x21;
    pub const TAP_TH: u8 = 0x2B;
}

/// Bits of MOTION_INT (0x09), INT_SET_0 (0x16) and INT_MAP_0 (0x19).
#[allow(dead_code)]
pub mod motion {
    pub const ORIENT: u8 = 1 << 6;
    pub const S_TAP: u8 = 1 << 5;
    pub const D_TAP: u8 = 1 << 4;
    pub const ACTIVE: u8 = 1 << 2;
    pub const FREEFALL: u8 = 1 << 0;
}

/// +-2 g range, 12 bit: 1024 LSB/g.
pub const LSB_PER_G: i32 = 1024;

#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub x: i16,
    pub y: i16,
    pub z: i16,
}

/// Raw axis value to milli-g.
pub fn mg(raw: i16) -> i32 {
    raw as i32 * 1000 / LSB_PER_G
}

fn write(bus: &mut bus::Bus, reg: u8, val: u8) -> Result<(), Error> {
    bus.blocking_write(ADDR, &[reg, val])
}

fn read(bus: &mut bus::Bus, reg: u8, buf: &mut [u8]) -> Result<(), Error> {
    bus.blocking_write_read(ADDR, &[reg], buf)
}

pub async fn part_id() -> Result<u8, Error> {
    let mut g = bus::lock().await;
    let mut b = [0];
    read(g.bus(), reg::PARTID, &mut b)?;
    Ok(b[0])
}

/// +-2 g, 125 Hz, normal mode. Single tap on INT1, push-pull, active high, latched 250 ms.
pub async fn init() -> Result<(), Error> {
    let mut g = bus::lock().await;
    let bus = g.bus();
    write(bus, reg::RANGE, 0x00)?; // FS = +-2 g
    write(bus, reg::ODR, 0x07)?; // all axes on, 125 Hz
    write(bus, reg::POWER_MODE, 0x1E)?; // normal mode, BW bits at reset value
    write(bus, reg::TAP_TH, 0x0A)?; // 10 x 62.5 mg (reset default)
    write(bus, reg::INT_SET_0, motion::S_TAP)?;
    write(bus, reg::INT_MAP_0, motion::S_TAP)?;
    write(bus, reg::INT_CONFIG, 0x01)?; // INT1 push-pull, active high
    write(bus, reg::INT_LATCH, 0x81)?; // clear latched, temporary latch 250 ms
    Ok(())
}

/// Suspend mode (~1 uA): no measuring, no interrupts. INT1 active high, so it idles low.
/// No-op before the bus is initialised (shutdown during the start-up battery check).
pub async fn suspend() -> Result<(), Error> {
    let mut g = bus::lock().await;
    let Some(bus) = g.try_bus() else { return Ok(()) };
    write(bus, reg::INT_SET_0, 0x00)?;
    write(bus, reg::INT_CONFIG, 0x01)?;
    write(bus, reg::POWER_MODE, 0b11_0_1111_0)
}

pub async fn sample() -> Result<Sample, Error> {
    let mut g = bus::lock().await;
    let mut b = [0u8; 6];
    read(g.bus(), reg::ACC_X_LSB, &mut b)?;
    // 12-bit two's complement, left aligned
    let axis = |lo: u8, hi: u8| i16::from_le_bytes([lo, hi]) >> 4;
    Ok(Sample { x: axis(b[0], b[1]), y: axis(b[2], b[3]), z: axis(b[4], b[5]) })
}

#[allow(dead_code)]
pub async fn motion_status() -> Result<u8, Error> {
    let mut g = bus::lock().await;
    let mut b = [0];
    read(g.bus(), reg::MOTION_INT, &mut b)?;
    Ok(b[0])
}

/// Probe and set up the accelerometer; logs a self-check (|a| should be about 1 g at rest).
pub async fn start() -> bool {
    match part_id().await {
        Ok(PART_ID) => {}
        Ok(id) => {
            log!("Accel: 0x{:02x} answered with PARTID 0x{:02x}, expected 0x{:02x}", ADDR, id, PART_ID);
            return false;
        }
        Err(e) => {
            log!("Accel: no answer at 0x{:02x} ({:?})", ADDR, e);
            return false;
        }
    }
    if let Err(e) = init().await {
        log!("Accel: init failed ({:?})", e);
        return false;
    }
    Timer::after_millis(20).await; // first samples at 125 Hz
    match sample().await {
        Ok(s) => {
            let (x, y, z) = (mg(s.x), mg(s.y), mg(s.z));
            log!("Accel: MSA3S02 OK, x {} y {} z {} mg, |a|^2 {} (1 g = 1000000)", x, y, z, x * x + y * y + z * z);
        }
        Err(e) => { log!("Accel: read failed ({:?})", e); }
    }
    true
}

/// Logs single taps (INT1 on ACC_INT, polled: a tap latches it high for 250 ms).
#[embassy_executor::task]
pub async fn tap_task(int: Input<'static, PB4>) -> ! {
    let mut was_high = false;
    loop {
        let high = int.is_high();
        if high && !was_high {
            log!("Accel: tap");
        }
        was_high = high;
        Timer::after_millis(20).await;
    }
}
