//! Audio mode: the buzzer plays the badge's orientation. Roll is the loudness, pitch the frequency,
//! and neither influences the other. While the badge is shaken in the main mode (`shake`), it plays
//! too, semi-random sounds: the frequency from the pitch, at a fixed loudness ([`SHAKE_LOUDNESS`]).
//!
//! The accelerometer (on the back) only measures where down is, so there are two independent
//! angles, not three:
//!
//! - **pitch**: tilt of the long (y) axis against the horizontal, -90..90 degrees
//! - **roll**: rotation around that axis, -90..90 degrees. Measured around the badge's own axis, not
//!   as the x axis' tilt against the horizontal: that one shrinks with pitch.
//! - **yaw**, only displayed: *not* a heading. Turning the badge while it lies flat can't be measured.
//!   This is its rotation in its own plane, the direction of "down" across the front, -180..180
//!   degrees, 0 with -y down, unknown (`None`) while flat. It follows from the other two, so using it
//!   for the loudness would make that depend on pitch.
//!
//! With the long axis vertical (upright, pitch +-90) roll has no meaning; the last one is kept from
//! [`UPRIGHT`] on. Both flat positions are the same here (roll 0, silent), accelerometer down
//! (screen up) and up: otherwise roll would jump by 180 degrees when pitch passes the vertical.

use core::cell::Cell;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::Timer;
use libm::{atan2f, exp2f, hypotf};

use crate::modes::{self, Mode};
use crate::{accel, buzzer, power, shake};

/// Silent up to this roll, degrees.
const DEAD_ZONE: f32 = 10.0;
/// Loudest from this roll on, degrees.
const FULL_ROLL: f32 = 60.0;
/// Frequency with pitch at 0.
const CENTER_HZ: f32 = 1000.0;
/// Octaves up / down at pitch +-90 degrees.
const PITCH_OCTAVES: f32 = 1.5;

/// Roll is kept while less than this part of gravity is across the long axis: 0.2 is a pitch of
/// more than 78 degrees.
const UPRIGHT: f32 = 0.2;

/// Loudness while the badge is shaken in the main mode, 0..=100.
const SHAKE_LOUDNESS: u32 = 25;

const POLL_MS: u64 = 20;
/// Weight of a new sample in the average (hand tremor, noise): settles in ~0.1 s.
const SMOOTHING: f32 = 0.25;

/// Angles in degrees.
#[derive(Clone, Copy)]
pub struct Tilt {
    pub yaw: Option<i16>,
    pub pitch: i16,
    pub roll: i16,
    pub hz: u32,
    /// 0..=100
    pub loudness: u32,
}

static LATEST: Mutex<CriticalSectionRawMutex, Cell<Option<Tilt>>> = Mutex::new(Cell::new(None));

/// Latest orientation; `None` while not playing or without an accelerometer.
pub fn latest() -> Option<Tilt> {
    LATEST.lock(|l| l.get())
}

/// From the direction of gravity, in any unit. `roll` and `loudness` (0..=1) are the previous values,
/// updated here.
fn tilt([x, y, z]: [f32; 3], roll: &mut f32, loudness: &mut f32) -> Tilt {
    let degrees = |rad: f32| rad * (180.0 / core::f32::consts::PI);
    let across = hypotf(x, z);
    let pitch = degrees(atan2f(y, across));
    if across > UPRIGHT * hypotf(across, y) {
        *roll = degrees(atan2f(x, z.abs()));
    }
    let in_plane = hypotf(x, y);
    let flat = degrees(atan2f(in_plane, z.abs())) < DEAD_ZONE;
    let yaw = if flat { None } else { Some(degrees(atan2f(x, -y)) as i16) };

    let target = ((roll.abs() - DEAD_ZONE) / (FULL_ROLL - DEAD_ZONE)).clamp(0.0, 1.0);
    *loudness += (target - *loudness) * SMOOTHING; // near upright, roll changes fast
    let octaves = pitch / 90.0 * PITCH_OCTAVES;
    Tilt {
        yaw,
        pitch: pitch as i16,
        roll: *roll as i16,
        hz: (CENTER_HZ * exp2f(octaves)) as u32,
        loudness: (*loudness * 100.0 + 0.5) as u32,
    }
}

#[embassy_executor::task]
pub async fn task() -> ! {
    let mut gravity: Option<[f32; 3]> = None;
    let (mut roll, mut loudness) = (0.0, 0.0);
    loop {
        Timer::after_millis(POLL_MS).await;
        let playing = match modes::mode() {
            Mode::Audio => true,
            Mode::Main => shake::active(),
            Mode::Info => false,
        };
        let sample = if playing && !power::shutting_down() {
            accel::sample().await.ok()
        } else {
            None
        };
        gravity = sample.map(|s| {
            let new = [s.x as f32, s.y as f32, s.z as f32];
            let old = gravity.unwrap_or(new);
            core::array::from_fn(|i| old[i] + (new[i] - old[i]) * SMOOTHING)
        });
        let mut tilt = gravity.map(|g| tilt(g, &mut roll, &mut loudness));
        if let (Some(t), Mode::Main) = (&mut tilt, modes::mode()) {
            t.loudness = SHAKE_LOUDNESS;
        }
        LATEST.lock(|l| l.set(tilt));
        match tilt {
            Some(t) => buzzer::live(t.hz, t.loudness),
            None => {
                buzzer::live(0, 0);
                (roll, loudness) = (0.0, 0.0);
            }
        }
    }
}
