//! Wisevision X032-6032TSWAG02-H14: 60 x 32 PMOLED, SSD1315, I2C 0x3C, internal charge pump.
//! Ported from `test-fw/oled-eyes/src/oled.rs` (ESP32-C3 test firmware).
//!
//! Power (README "Driver circuit"): VDD is the 3.3 V rail; VBAT (charge pump supply) is LIPO+
//! switched by Q5 (PA13, via `power`). RES# has an RC power-on reset, no GPIO.
//!
//! - Up: VDD on → display off → init → clear → VBAT on → 100 ms → display on.
//! - Down: display off → VBAT off → 100 ms → (VDD off).
//! - **On USB only for [`ON_USB`]** after plugging in, a button press or a shake ([`wake`]): VBAT comes
//!   from the cell, and the panel's current would keep the charger from terminating.
//!
//! The glass uses 60 x 32 of the SSD1315's 128 x 64 RAM: columns from [`COL_OFFSET`], rows from
//! [`ROW_OFFSET`]. The debug view's 1 px frame must touch all four edges.
//!
//! What is shown depends on the mode, see `modes`: an animated eye ([`Eye`]), the orientation
//! or debug info.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use ch58x_rs_kit::ble_periph::is_connected;
use ch58x_rs_kit::log;
use embassy_time::{Duration, Instant, Timer};

use crate::bus::{self, Error};
use crate::modes::{self, Mode};
use crate::text::{glyph, Line};
use crate::{battery, power, shake, tilt};

pub const ADDR: u8 = 0x3C;
pub const W: usize = 60;
pub const H: usize = 32;
const PAGES: usize = H / 8;

/// First RAM column of the glass (0xB0 page / column address).
const COL_OFFSET: u8 = 34;
/// 0xD3 display offset (vertical shift, wraps at 64).
const ROW_OFFSET: u8 = 0;
/// 0xDA argument: 0x12 alternative COM pins, 0x02 sequential.
const COM_PINS: u8 = 0x12;
const CONTRAST: u8 = 0x7F;

/// On USB the display switches off this long after the last [`wake`], so that the cell gets charged
/// completely.
const ON_USB: Duration = Duration::from_secs(60);

/// Last [`wake`], in ms since the start.
static WOKEN_MS: AtomicU32 = AtomicU32::new(0);

/// Switch the display back on (or keep it on) for [`ON_USB`]. No effect on battery, where it is
/// always on.
pub fn wake() {
    WOKEN_MS.store(Instant::now().as_millis() as u32, Relaxed);
}

/// On USB, and [`ON_USB`] is over. Not on the boards that see USB when there is none.
fn usb_blocks() -> bool {
    !cfg!(feature = "usblc6-workaround")
        && power::usb_present()
        && Instant::now().as_millis() as u32 - WOKEN_MS.load(Relaxed) >= ON_USB.as_millis() as u32
}

/// The panel is initialised and VBAT is on.
static ON: AtomicBool = AtomicBool::new(false);
pub fn is_on() -> bool {
    ON.load(Relaxed)
}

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
    cmds(bus, &[
        0xAE, // display off
        0xD5, 0x80, // clock divide / oscillator
        0xA8, (H - 1) as u8, // multiplex 1/32
        0xD3, ROW_OFFSET, // display offset
        0x40, // start line 0
        0x8D, 0x14, // charge pump on (7.5 V)
        0x20, 0x02, // page addressing
        0xA1, 0xC8, // segment remap, COM scan direction (rotate: 0xA0, 0xC0)
        0xDA, COM_PINS, // COM pins configuration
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
    let mut g = bus::lock().await;
    let bus = g.bus();
    let mut chunk = [0u8; 1 + W];
    chunk[0] = 0x40;
    for page in 0..PAGES {
        cmds(bus, &[0xB0 | page as u8, COL_OFFSET & 0x0F, 0x10 | (COL_OFFSET >> 4)])?;
        chunk[1..].copy_from_slice(&frame.0[page * W..(page + 1) * W]);
        bus.blocking_write(ADDR, &chunk)?;
    }
    Ok(())
}

// Generated by build.rs: `EYE_CONFUSED`, `EYE_MUSIC` and `ROUGHRAT` from `assets/*.pxo`, and `MOODS`,
// everything in `assets/random`. An animation is the duration in ms and the picture of each frame.
include!(concat!(env!("OUT_DIR"), "/eyes.rs"));
type Animation = &'static [(u16, Frame)];

#[derive(Clone, Copy, PartialEq)]
enum Face {
    /// One of [`MOODS`].
    Mood,
    Confused,
    Music,
}

/// The eye. In the main mode one random mood, looping; confused while the badge is shaken, then
/// another mood. Coming back from audio mode also changes it.
struct Eye {
    face: Face,
    /// Index in [`MOODS`].
    mood: usize,
    /// When the current animation started.
    start: Instant,
    /// Random generator state (xorshift32), never 0.
    random: u32,
}

impl Eye {
    fn new() -> Self {
        let mut eye = Self { face: Face::Mood, mood: 0, start: Instant::now(), random: 1 };
        eye.mood = eye.random_below(MOODS.len());
        log!("Eye: {} (of {})", MOODS[eye.mood].0, MOODS.len());
        eye
    }

    fn random_below(&mut self, n: usize) -> usize {
        // SysTick, 0.13 us: random enough at the start (calibrating the LSI takes a varying time),
        // and later through the moment of the shaking or button press
        self.random ^= unsafe { ch58x_hal::ble::srand() };
        self.random = self.random.max(1);
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        (self.random >> 8) as usize % n
    }

    /// The picture to show now, and when the next one is due.
    fn picture(&mut self) -> (&'static Frame, Instant) {
        let face = if modes::mode() == Mode::Audio {
            Face::Music
        } else if shake::active() {
            Face::Confused
        } else {
            Face::Mood
        };
        if face != self.face {
            self.face = face;
            self.start = Instant::now();
            if face == Face::Mood {
                // any but the last one (if there are several)
                self.mood = (self.mood + 1 + self.random_below((MOODS.len() - 1).max(1))) % MOODS.len();
                log!("Eye: {}", MOODS[self.mood].0);
            }
        }
        let animation = match face {
            Face::Mood => MOODS[self.mood].1,
            Face::Confused => &EYE_CONFUSED,
            Face::Music => &EYE_MUSIC,
        };
        current_frame(animation, self.start)
    }
}

/// The current picture of an animation looping since `start`, and when the next one is due.
fn current_frame(animation: Animation, start: Instant) -> (&'static Frame, Instant) {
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

/// Info mode, second view: where to find the project (the font has upper case only, GitHub ignores case).
fn draw_link(frame: &mut Frame) {
    const LINES: [&str; 3] = ["GITHUB.COM/", "ROUGH-RAT/", "CITIZENBADGE"];
    frame.clear();
    for (i, line) in LINES.iter().enumerate() {
        let width = 4 * line.len() - 1;
        frame.text((W - width) / 2, 4 + 9 * i, line);
    }
}

/// Audio mode, second view: the angles in degrees, and what they play.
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

/// Keeps the panel powered exactly while allowed (switched on or on USB, see [`usb_blocks`], and not
/// shutting down) and shows the current view.
#[embassy_executor::task]
pub async fn display_task() -> ! {
    let mut frame = Frame::new();
    let mut retry_at = Instant::now();
    let mut eye = Eye::new();
    loop {
        let allowed = (power::holding() || power::usb_present())
            && !usb_blocks()
            && battery::display_allowed()
            && !power::shutting_down();
        if !allowed && (ON.load(Relaxed) || power::vbat_is_on()) {
            power_down().await;
            log!("OLED off");
        }
        if allowed && !ON.load(Relaxed) && Instant::now() >= retry_at {
            match power_up().await {
                Ok(()) => { log!("OLED on"); }
                Err(e) => {
                    log!("OLED: no answer at 0x{:02x} ({:?}), retrying in 5 s", ADDR, e);
                    power::set_vbat_for_display(false);
                    retry_at = Instant::now() + Duration::from_secs(5);
                }
            }
        }
        let mut wake = Instant::now() + Duration::from_millis(50);
        if ON.load(Relaxed) {
            let (picture, next) = match (modes::mode(), modes::view()) {
                (Mode::Main, _) | (Mode::Audio, 0) => eye.picture(),
                (Mode::Info, 2) => current_frame(&ROUGHRAT, Instant::from_ticks(0)),
                (mode, view) => {
                    match (mode, view) {
                        (Mode::Audio, _) => draw_tilt(&mut frame),
                        (_, 0) => draw_debug(&mut frame),
                        _ => draw_link(&mut frame),
                    }
                    (&frame, wake)
                }
            };
            wake = wake.min(next); // on time for the next animation frame
            if let Err(e) = show(picture).await {
                log!("OLED: write failed ({:?})", e);
            }
        }
        Timer::at(wake).await;
    }
}
