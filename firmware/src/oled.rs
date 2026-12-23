//! Wisevision X032-6032TSWAG02-H14: 60 x 32 PMOLED, SSD1315, I2C 0x3C, internal charge pump.
//! Ported from `test-fw/oled-eyes/src/oled.rs` (ESP32-C3 test firmware).
//!
//! Power (README "Driver circuit"): VDD is the 3.3 V rail; VBAT (charge pump supply) is LIPO+
//! switched by Q5 (PA13, via `power`). RES# has an RC power-on reset, no GPIO.
//!
//! - Up: VDD on → display off → init → clear → VBAT on → 100 ms → display on.
//! - Down: display off → VBAT off → 100 ms → (VDD off).
//! - **Not while USB is present** (release): VBAT comes from the cell, and the panel's current
//!   would keep the charger from terminating. [`display_task`] powers the panel down on USB
//!   insertion. For bring-up [`ON_USB`] lifts this.
//!
//! Not verified yet: which of the SSD1315's 128 x 64 RAM columns/rows the 60 x 32 glass uses,
//! and the COM pin configuration. The defaults below are a guess (centred: column 34, row 0,
//! alternative COM pins); tune them live with `oled cfg <col> <row> <com>` on the console and
//! the debug view (its 1 px frame must touch all four edges).
//!
//! What is shown depends on the mode, see `modes`: the eye, which moves while other badges are
//! around, or the submode's information.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use ch58x_rs_kit::ble_periph::is_connected;
use ch58x_rs_kit::log;
use embassy_time::{Duration, Instant, Timer};

use crate::bus::{self, Error};
use crate::modes::{self, Mode};
use crate::text::{glyph, Line};
use crate::{battery, nearby, power, tilt};

pub const ADDR: u8 = 0x3C;
pub const W: usize = 60;
pub const H: usize = 32;
const PAGES: usize = H / 8;

/// First RAM column of the glass (0xB0 page / column address). Guess, see module docs.
static COL_OFFSET: AtomicU8 = AtomicU8::new(34);
/// 0xD3 display offset (vertical shift, wraps at 64).
static ROW_OFFSET: AtomicU8 = AtomicU8::new(0);
/// 0xDA argument: 0x12 alternative COM pins, 0x02 sequential.
static COM_PINS: AtomicU8 = AtomicU8::new(0x12);
const CONTRAST: u8 = 0x7F;

/// Bring-up: allow the display while USB is present (also on a charging boot, without
/// PWR_HOLD). The panel then draws from the cell during charging, which can keep the TP4054
/// from terminating. Set to `false` for the release firmware.
pub const ON_USB: bool = true;

/// USB present and the display isn't allowed on USB.
fn usb_blocks() -> bool {
    !ON_USB && power::usb_present()
}

/// The panel is initialised and VBAT is on.
static ON: AtomicBool = AtomicBool::new(false);
/// Switched off from the console (`oled off`).
static DISABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(on: bool) {
    DISABLED.store(!on, Relaxed);
}

pub fn is_on() -> bool {
    ON.load(Relaxed)
}

pub fn config() -> (u8, u8, u8) {
    (COL_OFFSET.load(Relaxed), ROW_OFFSET.load(Relaxed), COM_PINS.load(Relaxed))
}

/// New RAM geometry; the display task re-initialises the panel.
pub fn set_config(col: u8, row: u8, com: u8) {
    COL_OFFSET.store(col.min(128 - W as u8), Relaxed);
    ROW_OFFSET.store(row & 0x3F, Relaxed);
    COM_PINS.store(com, Relaxed);
    REINIT.store(true, Relaxed);
}
static REINIT: AtomicBool = AtomicBool::new(false);

/// 1-bit frame buffer in the controller's page layout: byte `page * W + x`, bit `y % 8`.
pub struct Frame(pub [u8; W * PAGES]);

impl Frame {
    pub const fn new() -> Self {
        Self([0; W * PAGES])
    }
    pub fn clear(&mut self) {
        self.0.fill(0);
    }
    pub fn set(&mut self, x: usize, y: usize, on: bool) {
        if x < W && y < H {
            let (i, bit) = ((y / 8) * W + x, 1u8 << (y % 8));
            if on {
                self.0[i] |= bit
            } else {
                self.0[i] &= !bit
            }
        }
    }
    pub fn rect(&mut self, x0: usize, y0: usize, w: usize, h: usize, fill: bool) {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                if fill || y == y0 || y == y0 + h - 1 || x == x0 || x == x0 + w - 1 {
                    self.set(x, y, true);
                }
            }
        }
    }
    /// Text in the 3 x 5 font, 4 px per character; `x`, `y` is the top left corner.
    pub fn text(&mut self, x: usize, y: usize, s: &str) {
        for (i, c) in s.bytes().enumerate() {
            let rows = glyph(c);
            for bit in 0..15 {
                if rows & (1 << (14 - bit)) != 0 {
                    self.set(x + 4 * i + bit % 3, y + bit / 3, true);
                }
            }
        }
    }
}

fn cmds(bus: &mut bus::Bus, c: &[u8]) -> Result<(), Error> {
    let mut b = [0u8; 32];
    b[1..=c.len()].copy_from_slice(c); // b[0] = 0x00: command stream
    bus.blocking_write(ADDR, &b[..=c.len()])
}

/// Zero the whole controller RAM (128 x 64).
fn clear_ram(bus: &mut bus::Bus) -> Result<(), Error> {
    let mut z = [0u8; 1 + 128];
    z[0] = 0x40;
    for page in 0..8u8 {
        cmds(bus, &[0xB0 | page, 0x00, 0x10])?;
        bus.blocking_write(ADDR, &z)?;
    }
    Ok(())
}

fn init_panel(bus: &mut bus::Bus) -> Result<(), Error> {
    let (_, row, com) = config();
    cmds(bus, &[
        0xAE, // display off
        0xD5, 0x80, // clock divide / oscillator
        0xA8, (H - 1) as u8, // multiplex 1/32
        0xD3, row, // display offset
        0x40, // start line 0
        0x8D, 0x14, // charge pump on (7.5 V)
        0x20, 0x02, // page addressing
        0xA1, 0xC8, // segment remap, COM scan direction (rotate: 0xA0, 0xC0)
        0xDA, com, // COM pins configuration
        0x81, CONTRAST,
        0xD9, 0xF1, // pre-charge
        0xDB, 0x20, // VCOMH
        0x2E, // no scroll
        0xA4, // output follows RAM
        0xA6, // not inverted
    ])?;
    clear_ram(bus)
}

/// Power-up sequence, see module docs. Fails (and leaves VBAT off) when the panel doesn't answer.
pub async fn power_up() -> Result<(), Error> {
    if usb_blocks() || power::shutting_down() {
        return Ok(());
    }
    {
        let mut g = bus::lock().await;
        init_panel(g.bus())?;
    }
    power::set_vbat_for_display(true);
    Timer::after_millis(100).await;
    {
        let mut g = bus::lock().await;
        cmds(g.bus(), &[0xAF])?;
    }
    ON.store(true, Relaxed);
    Ok(())
}

/// Power-down sequence: display off, VBAT off, 100 ms. Also used by `power::shutdown`.
pub async fn power_down() {
    if !ON.load(Relaxed) && !power::vbat_is_on() {
        return;
    }
    {
        let mut g = bus::lock().await;
        if let Some(bus) = g.try_bus() {
            if let Err(e) = cmds(bus, &[0xAE]) {
                log!("OLED: display off failed: {:?}", e);
            }
        }
    }
    ON.store(false, Relaxed);
    power::set_vbat_for_display(false);
    Timer::after_millis(100).await;
}

pub async fn show(frame: &Frame) -> Result<(), Error> {
    let c0 = COL_OFFSET.load(Relaxed);
    let mut g = bus::lock().await;
    let bus = g.bus();
    let mut chunk = [0u8; 1 + W];
    chunk[0] = 0x40;
    for page in 0..PAGES {
        cmds(bus, &[0xB0 | page as u8, c0 & 0x0F, 0x10 | (c0 >> 4)])?;
        chunk[1..].copy_from_slice(&frame.0[page * W..(page + 1) * W]);
        bus.blocking_write(ADDR, &chunk)?;
    }
    Ok(())
}

// The eye: `static EYE: [(u16, Frame); N]`, duration in ms and picture, generated by build.rs
// from `assets/eye.pxo`.
include!(concat!(env!("OUT_DIR"), "/eye.rs"));

/// The current picture of an animation looping since `start`, and when the next one is due.
fn current_frame(animation: &'static [(u16, Frame)], start: Instant) -> (&'static Frame, Instant) {
    let now = start.elapsed().as_millis();
    let total: u64 = animation.iter().map(|(ms, _)| *ms as u64).sum();
    let mut end = now - now % total;
    for (ms, frame) in animation {
        end += *ms as u64;
        if now < end {
            return (frame, start + Duration::from_millis(end));
        }
    }
    unreachable!()
}

/// Debug view: a 1 px frame on the outermost pixels (shows where the glass starts) and four lines
/// of at most 14 characters.
fn draw_debug(frame: &mut Frame) {
    frame.clear();
    frame.rect(0, 0, W, H, false);

    let up = Instant::now().as_secs();
    let mv = battery::last_mv();
    let yn = |b: bool| if b { 'Y' } else { 'N' };
    let mut lines = [const { Line::<14>::new() }; 4];
    let _ = write!(lines[0], "UP {}:{:02}:{:02}", up / 3600, up / 60 % 60, up % 60);
    let _ = write!(lines[1], "BAT {}.{:02}V {}%", mv / 1000, mv % 1000 / 10, battery::percent(mv));
    let _ = write!(lines[2], "USB {}  HOLD {}", yn(power::usb_present()), yn(power::holding()));
    let _ = write!(lines[3], "BLE {}", if is_connected() { "CONNECTED" } else { "IDLE" });
    for (i, line) in lines.iter().enumerate() {
        frame.text(3, 3 + 7 * i, line.as_str());
    }
}

/// Sound mode: the angles in degrees, and what they play.
fn draw_tilt(frame: &mut Frame) {
    frame.clear();
    let mut lines = [const { Line::<15>::new() }; 4];
    let tilt = tilt::latest();
    let _ = match tilt.and_then(|t| t.yaw) {
        Some(yaw) => write!(lines[0], "YAW   {:4}", yaw),
        None => write!(lines[0], "YAW     --"), // flat, see `tilt`
    };
    if let Some(t) = tilt {
        let _ = write!(lines[1], "PITCH {:4}", t.pitch);
        let _ = write!(lines[2], "ROLL  {:4}", t.roll);
        let _ = write!(lines[3], "{}HZ {}%", t.hz, t.loudness);
    }
    for (i, line) in lines.iter().enumerate() {
        frame.text(0, 8 * i, line.as_str());
    }
}

/// Nearby badges, strongest first: ID, signal strength in dBm and as a bar. More than three take
/// turns, page by page. The first line is this badge's own ID and the number of badges it hears.
fn draw_nearby(frame: &mut Frame) {
    const ROWS: usize = 3;
    const PAGE_MS: u64 = 3000;
    frame.clear();
    let (badges, count) = nearby::list();
    let mut line = Line::<15>::new();
    let _ = write!(line, "{:04X} SEES {}", nearby::own_id(), count);
    frame.text(0, 0, line.as_str());

    let pages = count.div_ceil(ROWS).max(1);
    let page = (Instant::now().as_millis() / PAGE_MS) as usize % pages;
    for (i, badge) in badges.iter().flatten().skip(page * ROWS).take(ROWS).enumerate() {
        let y = 9 + 8 * i;
        line.clear();
        let _ = write!(line, "{:04X} {}", badge.id(), badge.rssi());
        frame.text(0, y, line.as_str());
        // -100 dBm (barely heard) .. -40 dBm (next to each other)
        let bar = (badge.rssi() + 100).clamp(0, 60) as usize * 22 / 60;
        frame.rect(38, y + 1, bar.max(1), 3, true);
    }
}

/// Keeps the panel powered exactly while allowed (switched on, on battery, not shutting down,
/// not disabled) and shows the current view.
#[embassy_executor::task]
pub async fn display_task() -> ! {
    let mut frame = Frame::new();
    let mut retry_at = Instant::now();
    // since when other badges are around: the eye moves then, from the first picture on
    let mut company: Option<Instant> = None;
    loop {
        let allowed = (power::holding() || (ON_USB && power::usb_present()))
            && !usb_blocks()
            && battery::display_allowed()
            && !power::shutting_down()
            && !DISABLED.load(Relaxed);
        if REINIT.load(Relaxed) && ON.load(Relaxed) {
            REINIT.store(false, Relaxed);
            power_down().await;
        }
        if !allowed && (ON.load(Relaxed) || power::vbat_is_on()) {
            power_down().await;
        }
        if allowed && !ON.load(Relaxed) && Instant::now() >= retry_at {
            match power_up().await {
                Ok(()) => { log!("OLED on (column {}, row {}, COM 0x{:02x})", config().0, config().1, config().2); }
                Err(e) => {
                    log!("OLED: no answer at 0x{:02x} ({:?}), retrying in 5 s", ADDR, e);
                    power::set_vbat_for_display(false);
                    retry_at = Instant::now() + Duration::from_secs(5);
                }
            }
        }
        let mut wake = Instant::now() + Duration::from_millis(50);
        if ON.load(Relaxed) {
            company = if nearby::any() { company.or(Some(Instant::now())) } else { None };
            let picture = if modes::submode() {
                match modes::mode() {
                    Mode::Nearby => draw_nearby(&mut frame),
                    Mode::Second => draw_debug(&mut frame),
                    Mode::Sound => draw_tilt(&mut frame),
                }
                &frame
            } else if let Some(start) = company {
                // the same eye in all modes for now
                let (picture, next) = current_frame(&EYE, start);
                wake = wake.min(next); // on time for the next animation frame
                picture
            } else {
                &EYE[0].1
            };
            if let Err(e) = show(picture).await {
                log!("OLED: write failed ({:?})", e);
            }
        }
        Timer::at(wake).await;
    }
}
