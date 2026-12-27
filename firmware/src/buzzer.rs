//! Buzzer: simple melodies in ABC notation (`abc-note-stream`, from papajbadge-rs).
//!
//! Hardware (README "Audio"): magnetic buzzer (16 Ohm, 2.7 kHz resonance) from VSYS through R47
//! (10 Ohm), switched low-side by Q7 (gate PA9, TMR0) and Q8 (gate PA10, TMR1) in parallel.
//! One voice on TMR1 PWM (PA10, Q8). PA9 (Q7) stays low and Q7 is removed: PA9 is also TXD1,
//! and the ROM boot code probably drives it (UART1 ISP), which made a pop at power-up.
//!
//! **The gate must idle low:** PA10 high with no PWM is a DC current of ~150-190 mA through the
//! coil and R47. So the PWM uses polarity 0 ("default low, high active", unlike papajbadge's
//! amplifier board), the timer output is disabled between notes, and the GPIO level under it is
//! low. [`force_off`] is also called from the fatal-error hook.
//!
//! **Sweeps** ([`sweep`]) change the frequency in TMR1's cycle-end interrupt, once per PWM cycle: a
//! square wave can't change pitch faster. Don't restart the timer at a fixed fast rate instead: if
//! that is shorter than the on-time, the gate never goes low (DC through the coil).
//!
//! Supported ABC: what `abc-note-stream` parses (C major / A minor, `,` and `'` octaves, note
//! lengths as single digits, `z`/`x` rests). Note lengths are multiples of the tune's `L:` unit,
//! and the tempo is given per tune as [`Tune::unit_ms`] (the parser doesn't read `Q:`).

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use abc_note_stream::AbcIter;
use ch58x_hal as hal;
use ch58x_rs_kit::log;
use critical_section::Mutex;
use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::Timer;
use hal::interrupt::Interrupt as _;
use libm::{exp2f, log2f};

/// PWM duty in 1/1000 (time the coil is on). 50 % is the loudest; R47 is rated for it on USB.
const MAX_DUTY: u32 = 500;
/// Silence at the end of each note, in 1/8 of the note: separates repeated notes.
const GAP_EIGHTHS: u32 = 1;

pub struct Tune {
    pub name: &'static str,
    pub abc: &'static [u8],
    /// Duration of one `L:` unit in ms.
    pub unit_ms: u32,
}

/// Polish "Barka", from papajbadge-rs.
static BARKA: Tune = Tune {
    name: "barka",
    unit_ms: 320,
    abc: b"
    X:1
    T:Barka
    M:6/8
    L:1/8
    R:jig
    K:C
    C6 | A3 A3- | AAB cBA | G3 G3- | G3 F2 E | F3 F3- | FFG AGF | E3 E3- |
    E3 C2 C | A3 A3- | AAB cBA | G3 G3- | G3 F2 E | F3 F3- | FDE FED | C6 | x6 |
    E6- | EDE FED | C3 C3- | C3 D2 E | F3 F3-  | F2 F FFE | D3 D3- | D2 G, C2 D |
    E3 E3- | E2 E F2 D | C3 C3 | x6 |
    C6 | A3 A3- | AAB cBA | G3 G3- | G3 F2 E | F3 F3- | FFG AGF | E3 E3- |
    E3 C2 C | A3 A3- | AAB cBA | G3 G3- | G3 F2 E | F3 F3- | FDE FED | C6 | x6 |
    ",
};

/// Short rising arpeggio, e.g. for "switched on".
static HELLO: Tune = Tune {
    name: "hello",
    unit_ms: 90,
    abc: b"
    X:2
    T:Hello
    M:4/4
    L:1/16
    K:C
    c e g c'2
    ",
};

/// Falling arpeggio, e.g. for "switching off".
static BYE: Tune = Tune {
    name: "bye",
    unit_ms: 90,
    abc: b"
    X:3
    T:Bye
    M:4/4
    L:1/16
    K:C
    c' g e c2
    ",
};

pub static TUNES: [&Tune; 3] = [&BARKA, &HELLO, &BYE];

pub fn find(name: &str) -> Option<&'static Tune> {
    TUNES.iter().copied().find(|t| t.name == name)
}

enum Cmd {
    Play(&'static Tune),
    Tone { hz: u32, ms: u32 },
    Sweep { from: u32, to: u32, ms: u32 },
    Stop,
}

static CMD: Signal<CriticalSectionRawMutex, Cmd> = Signal::new();
static PLAYING: AtomicBool = AtomicBool::new(false);

/// Play a tune (replaces whatever is playing).
pub fn play(tune: &'static Tune) {
    CMD.signal(Cmd::Play(tune));
}

/// One tone, `hz` for `ms`.
pub fn tone(hz: u32, ms: u32) {
    CMD.signal(Cmd::Tone { hz, ms });
}

/// Glide from `from` to `to` Hz in `ms`, evenly in pitch (octaves). Clamped to [`SWEEP_HZ`] and
/// [`SWEEP_MS`].
pub fn sweep(from: u32, to: u32, ms: u32) {
    CMD.signal(Cmd::Sweep { from, to, ms });
}

pub fn stop() {
    CMD.signal(Cmd::Stop);
}

/// Something is playing (the battery monitor avoids measuring under the buzzer's load).
pub fn is_playing() -> bool {
    PLAYING.load(Relaxed) || LIVE.load(Relaxed) != 0
}

/// The live tone being played, `hz << 16 | duty`, 0 for none.
static LIVE: AtomicU32 = AtomicU32::new(0);

/// Continuous tone, for sound that is updated all the time: `loudness` in percent, 0 is silence.
/// Tunes and [`tone`] have priority. Thread mode only.
pub fn live(hz: u32, loudness: u32) {
    if PLAYING.load(Relaxed) {
        LIVE.store(0, Relaxed); // the player has the timer; start over when it is done
        return;
    }
    // hearing is roughly logarithmic: the square makes the steps more even
    let duty = MAX_DUTY * loudness.min(100).pow(2) / 10_000;
    let old = LIVE.load(Relaxed);
    if duty == 0 {
        if old != 0 {
            force_off();
            LIVE.store(0, Relaxed);
        }
        return;
    }
    // every change restarts the PWM period: leave out the inaudible ones (< 0.5 %)
    let hz = hz.clamp(MIN_HZ, MAX_HZ);
    let (old_hz, old_duty) = (old >> 16, old & 0xFFFF);
    if hz.abs_diff(old_hz) * 200 >= old_hz || duty != old_duty {
        tone_on(hz, duty);
        LIVE.store(hz << 16 | duty, Relaxed);
    }
}

/// Lowest frequency: TMR1's end count is 26 bits (60 MHz / 2^26 ~ 1 Hz); keep it audible.
const MIN_HZ: u32 = 20;
const MAX_HZ: u32 = 20_000;

/// TMR1 PWM on PA10 at `hz`, on for `duty` / 1000 of the time, polarity "default low, high active".
fn tone_on(hz: u32, duty: u32) {
    if crate::power::shutting_down() {
        return;
    }
    let hz = hz.clamp(MIN_HZ, MAX_HZ);
    let end = hal::sysctl::clocks().hclk.to_Hz() / hz;
    let high = end * duty.min(MAX_DUTY) / 1000;
    sweep_irq(false);
    start_pwm(end, high);
}

/// Restart the PWM with a new cycle: `high` clocks on, then off until `end`.
fn start_pwm(end: u32, high: u32) {
    let tmr = unsafe { &*hal::pac::TMR1::PTR };
    unsafe {
        tmr.ctrl_mod().write(|w| w.tmr_all_clear().set_bit()); // stop, empty the FIFO
        tmr.int_flag().write(|w| w.tmr_if_cyc_end().set_bit()); // write 1 to clear
        tmr.cnt_end().write(|w| w.cnt_end().bits(end));
        tmr.ctrl_mod().write(|w| {
            w.tmr_all_clear()
                .clear_bit()
                .tmr_mode_in()
                .clear_bit() // PWM
                .tmr_out_polar__tmr_cap_count()
                .clear_bit() // default low, high active
                .tmr_pwm_repeat__tmr_cap_edge()
                .bits(0b00)
                .tmr_count_en()
                .set_bit()
                .tmr_out_en()
                .set_bit()
        });
        tmr.fifo().write(|w| w.fifo().bits(high));
    }
}

/// Timer stopped, output disabled: PA10 follows its GPIO level (low). Safe from any context.
pub fn force_off() {
    sweep_irq(false); // first, or the interrupt could start the PWM again
    let tmr = unsafe { &*hal::pac::TMR1::PTR };
    tmr.ctrl_mod().write(|w| w.tmr_all_clear().set_bit());
}

/// Sweep frequencies: every cycle is an interrupt, and wakes the executor. 8 kHz bounds that load.
pub const SWEEP_HZ: core::ops::RangeInclusive<u32> = 100..=8_000;
pub const SWEEP_MS: core::ops::RangeInclusive<u32> = 5..=10_000;
/// The pitch curve is calculated at the start for this many equal steps in time (the CPU has no
/// FPU); the interrupt interpolates between them.
const STEPS: usize = 16;

struct Sweep {
    /// PWM cycle in clocks at the start of each step, and at the end.
    cycles: [u32; STEPS + 1],
    /// Length of a step in clocks.
    step: u32,
    /// Clocks played so far, including the running cycle.
    elapsed: u32,
}

impl Sweep {
    /// PWM cycle in clocks at `elapsed`, `None` when the sweep is over.
    fn cycle_now(&self) -> Option<u32> {
        let i = (self.elapsed / self.step) as usize;
        if i >= STEPS {
            return None;
        }
        let (a, b) = (self.cycles[i] as i32, self.cycles[i + 1] as i32);
        let part = (self.elapsed % self.step / (self.step / 256)).min(256) as i32;
        // at most 600 000 clocks (100 Hz) * 256: fits
        Some((a + (b - a) * part / 256) as u32)
    }
}

static SWEEP: Mutex<RefCell<Option<Sweep>>> = Mutex::new(RefCell::new(None));

/// TMR1's cycle-end interrupt, only used by sweeps.
fn sweep_irq(on: bool) {
    let tmr = unsafe { &*hal::pac::TMR1::PTR };
    tmr.inter_en().write(|w| w.tmr_ie_cyc_end().bit(on));
}

fn sweep_on(from: u32, to: u32, ms: u32) {
    if crate::power::shutting_down() {
        return;
    }
    let hclk = hal::sysctl::clocks().hclk.to_Hz();
    let octaves = log2f(to as f32 / from as f32);
    let cycles = core::array::from_fn(|i| {
        let hz = from as f32 * exp2f(octaves * i as f32 / STEPS as f32);
        (hclk as f32 / hz) as u32
    });
    let first = cycles[0];
    force_off();
    critical_section::with(|cs| {
        SWEEP.borrow_ref_mut(cs).replace(Sweep {
            cycles,
            step: hclk / 1000 * ms / STEPS as u32,
            elapsed: first,
        });
        start_pwm(first, first / 2);
        sweep_irq(true);
    });
    unsafe { hal::interrupt::TMR1::enable() };
}

/// End of a PWM cycle: start the next one with its own length, or stop at the end of the sweep.
fn next_cycle() {
    let tmr = unsafe { &*hal::pac::TMR1::PTR };
    if tmr.inter_en().read().tmr_ie_cyc_end().bit_is_clear() {
        return; // was still pending when the sweep was stopped; the timer isn't ours any more
    }
    critical_section::with(|cs| {
        let mut sweep = SWEEP.borrow_ref_mut(cs);
        let next = sweep.as_mut().and_then(|s| s.cycle_now().map(|cycle| (s, cycle)));
        let Some((s, cycle)) = next else {
            force_off();
            *sweep = None;
            return;
        };
        // The timer has already begun another cycle, with the gate high: restarting it now would
        // make this on-time longer by the interrupt's latency, so take that off.
        let late = tmr.count().read().bits().min(cycle / 4);
        start_pwm(cycle - late, cycle / 2 - late);
        s.elapsed += cycle;
    });
}

#[qingke_rt::interrupt]
fn TMR1() {
    // Masked until `mret`, as in the HAL's SysTick handler: a nested interrupt would leave
    // interrupts disabled for good.
    let irq_before = qingke::register::gintenr::set_disable();
    next_cycle();
    unsafe { qingke::register::gintenr::write(irq_before & !0x8) };
}

/// Wait `ms`, or return the command that interrupts the wait.
async fn wait(ms: u32) -> Option<Cmd> {
    match select(Timer::after_millis(ms as u64), CMD.wait()).await {
        Either::First(()) => None,
        Either::Second(cmd) => Some(cmd),
    }
}

/// Run one command; returns the command that interrupted it, if any.
async fn run(cmd: Cmd) -> Option<Cmd> {
    match cmd {
        Cmd::Stop => None,
        Cmd::Tone { hz, ms } => {
            PLAYING.store(true, Relaxed);
            tone_on(hz, MAX_DUTY);
            wait(ms).await
        }
        Cmd::Sweep { from, to, ms } => {
            let clamp = |hz: u32| hz.clamp(*SWEEP_HZ.start(), *SWEEP_HZ.end());
            let ms = ms.clamp(*SWEEP_MS.start(), *SWEEP_MS.end());
            PLAYING.store(true, Relaxed);
            sweep_on(clamp(from), clamp(to), ms);
            // The interrupt ends it. Wait a little longer: embassy's clock runs 0.4 % fast, and the
            // last cycle is played to its end. The player then switches off in any case.
            wait(ms + ms / 100 + 12).await
        }
        Cmd::Play(tune) => {
            let notes = match AbcIter::new(tune.abc, 0) {
                Ok(notes) => notes,
                Err(e) => {
                    log!("Buzzer: tune '{}' invalid: {:?}", tune.name, e);
                    return None;
                }
            };
            log!("Buzzer: playing '{}'", tune.name);
            PLAYING.store(true, Relaxed);
            for note in notes {
                let ms = note.duration * tune.unit_ms;
                match note.freq {
                    Some(hz) => {
                        let gap = ms * GAP_EIGHTHS / 8;
                        tone_on(hz, MAX_DUTY);
                        if let Some(cmd) = wait(ms - gap).await {
                            return Some(cmd);
                        }
                        force_off();
                        if let Some(cmd) = wait(gap).await {
                            return Some(cmd);
                        }
                    }
                    None => {
                        force_off();
                        if let Some(cmd) = wait(ms).await {
                            return Some(cmd);
                        }
                    }
                }
            }
            None
        }
    }
}

#[embassy_executor::task]
pub async fn player() -> ! {
    force_off();
    let mut next = None;
    loop {
        let cmd = match next.take() {
            Some(cmd) => cmd,
            None => CMD.wait().await,
        };
        next = run(cmd).await;
        force_off();
        PLAYING.store(false, Relaxed);
    }
}
