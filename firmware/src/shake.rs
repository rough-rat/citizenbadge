//! Shake detection, in all modes (it also wakes the display on USB), from the change between accelerometer samples.
//!
//! The changes are averaged over ~0.2 s, so it takes repeated fast movement: one knock is too short
//! (and limited to [`MAX_CHANGE`]), turning the badge over or walking is too slow.
//! A shake of amplitude A g at f Hz averages about 4 * A * f * 0.02 s: 0.24 g for 1 g at 3 Hz.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use ch58x_rs_kit::log;
use embassy_time::{Duration, Instant, Timer};
use libm::sqrtf;

use crate::accel::{self, LSB_PER_G};
use crate::{oled, power};

const POLL_MS: u64 = 20;
/// Average change per sample that counts as shaking, g. Lower = more sensitive.
const THRESHOLD: f32 = 0.40;
/// Limit for a single change, g.
const MAX_CHANGE: f32 = 0.5;
/// Weight of a new change in the average.
const SMOOTHING: f32 = 0.1;
/// [`active`] stays on this long after the shaking.
const AFTER: Duration = Duration::from_millis(200);

/// After [`active`] ends, shaking is ignored for this long (also right after the start).
const COOLDOWN: Duration = Duration::from_secs(2);

/// End of [`active`], in ms since the start.
static UNTIL_MS: AtomicU32 = AtomicU32::new(0);

/// The badge is being shaken, or was within the last [`AFTER`].
pub fn active() -> bool {
    (Instant::now().as_millis() as u32) < UNTIL_MS.load(Relaxed)
}

#[embassy_executor::task]
pub async fn task() -> ! {
    let mut last: Option<[f32; 3]> = None;
    let mut average = 0.0;
    loop {
        Timer::after_millis(POLL_MS).await;
        if power::shutting_down() {
            last = None;
            average = 0.0;
            continue;
        }
        let Ok(s) = accel::sample().await else { continue };
        let new = [s.x, s.y, s.z].map(|v| v as f32 / LSB_PER_G as f32);
        let old = last.replace(new).unwrap_or(new);
        let change = sqrtf((0..3).map(|i| (new[i] - old[i]) * (new[i] - old[i])).sum());
        average += (change.min(MAX_CHANGE) - average) * SMOOTHING;
        if average >= THRESHOLD {
            if !active() {
                let ready_ms = UNTIL_MS.load(Relaxed) + COOLDOWN.as_millis() as u32;
                if (Instant::now().as_millis() as u32) < ready_ms {
                    continue;
                }
                log!("Shaken");
            }
            oled::wake();
            UNTIL_MS.store((Instant::now() + AFTER).as_millis() as u32, Relaxed);
        }
    }
}
