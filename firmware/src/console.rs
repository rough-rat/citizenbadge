//! Text console over the Nordic UART Service (any "BLE serial terminal" app, or nRF Connect).
//!
//! One command per line (`\r` or `\n` ends it; backspace edits). Replies are sent as
//! notifications, so subscribe to the TX characteristic first. Every command is also logged.
//!
//! ```text
//! help                  list commands
//! info                  name, address, firmware, uptime, reset cause, power state, battery
//! bat                   measure the battery now: mV, %, raw ADC code (for calibration)
//! mode N [sub]          go to mode N (1..3), or its submode (as the buttons do)
//! tilt                  yaw, pitch, roll and the tone they make (sound mode only)
//! near                  badges nearby: ID and signal strength (dBm), strongest first
//! acc                   one accelerometer sample in mg
//! oled on|off           allow / forbid the display (off on USB unless oled::ON_USB)
//! oled cfg C R M        RAM geometry: first column C, row offset R, COM pins M (hex, 12 or 02)
//! play [NAME|stop]      play a tune (no name: list them)
//! tone HZ [MS]          one tone (default 500 ms), e.g. `tone 2700` (the buzzer's resonance)
//! sweep FROM TO [MS]    glide between two frequencies (default 150 ms), e.g. `sweep 800 3000 150`
//! off                   switch the badge off (soft off while on USB)
//! reboot                restart (on battery this may switch the badge off, see README)
//! boot                  restart into the USB bootloader (wchisp)
//! ```

use core::fmt::Write as _;

use ch58x_hal as hal;
use ch58x_rs_kit::ble_periph::nus;
use ch58x_rs_kit::log;
use embassy_time::{Instant, Timer};

use crate::text::Line;
use crate::{accel, battery, buzzer, modes, nearby, oled, power, tilt};

pub struct Info {
    pub name: Line<20>,
    pub mac: [u8; 6],
    pub reset_cause: hal::wdog::ResetCause,
}

type Reply = Line<240>;

/// What a command does after its reply has been sent.
enum Then {
    Nothing,
    Off,
    Reboot,
    Bootloader,
}

impl Then {
    async fn run(self) {
        match self {
            Then::Nothing => {}
            Then::Off => power::shutdown(power::Reason::Console).await,
            Then::Reboot => {
                log!("Console: reboot");
                Timer::after_millis(200).await; // reply and log out
                unsafe { hal::soft_reset() }
            }
            Then::Bootloader => {
                log!("Console: entering the USB bootloader");
                Timer::after_millis(200).await;
                ch58x_rs_kit::bootloader::enter()
            }
        }
    }
}

#[embassy_executor::task]
pub async fn console(info: Info) -> ! {
    let mut line = Line::<64>::new();
    let mut session = None;
    loop {
        let packet = nus::receive().await;
        if session != Some(packet.session) {
            session = Some(packet.session); // new connection: drop a half-typed line
            line.clear();
        }
        for &b in packet.bytes() {
            match b {
                b'\r' | b'\n' => {
                    if line.as_bytes().is_empty() {
                        continue;
                    }
                    log!("nus> {}", line.as_str());
                    let mut reply = Reply::new();
                    let then = run(line.as_str(), &info, &mut reply).await;
                    let _ = reply.write_str("\r\n");
                    if let Err(e) = nus::send(packet.session, reply.as_bytes()).await {
                        log!("NUS: reply not sent ({:?})", e);
                    }
                    line.clear();
                    then.run().await;
                }
                8 | 127 => line.pop(),
                b => {
                    let _ = line.push(b);
                }
            }
        }
    }
}

fn parse_u8(s: Option<&str>, radix: u32) -> Option<u8> {
    u8::from_str_radix(s?, radix).ok()
}

async fn run(cmd: &str, info: &Info, out: &mut Reply) -> Then {
    let mut then = Then::Nothing;
    let mut words = cmd.split_ascii_whitespace();
    let r = match words.next().unwrap_or("") {
        "help" => out.write_str("help info bat mode N [sub] tilt near acc oled on|off|cfg C R M play [NAME|stop] tone HZ [MS] sweep FROM TO [MS] off reboot boot"),
        "info" => {
            let m = info.mac;
            let up = Instant::now().as_secs();
            write!(
                out,
                "{} fw {} mac {:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} up {}s reset {} usb {} hold {} oled {} bat {} mV",
                info.name.as_str(), env!("CARGO_PKG_VERSION"),
                m[5], m[4], m[3], m[2], m[1], m[0],
                up, info.reset_cause.name(), power::usb_present() as u8, power::holding() as u8,
                oled::is_on() as u8, battery::last_mv(),
            )
        }
        "bat" => match battery::measure().await {
            Some(r) => write!(
                out,
                "{} mV {}% raw {} (cutoff {} start {}{})",
                r.mv, battery::percent(r.mv), r.raw, battery::CUTOFF_MV, battery::BOOT_MIN_MV,
                if power::usb_present() { ", charging: reads high" } else { "" },
            ),
            None => out.write_str("ERR adc"),
        },
        "mode" => {
            let number = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
            if modes::set(number, words.next() == Some("sub")) {
                out.write_str("OK")
            } else {
                out.write_str("ERR mode 1..3 [sub]")
            }
        }
        "tilt" => match tilt::latest() {
            Some(t) => write!(out, "yaw {:?} pitch {} roll {}: {} Hz {}%", t.yaw, t.pitch, t.roll, t.hz, t.loudness),
            None => out.write_str("ERR only in mode 3"),
        },
        "near" => nearby::describe(out),
        "acc" => match accel::sample().await {
            Ok(s) => write!(out, "x {} y {} z {} mg", accel::mg(s.x), accel::mg(s.y), accel::mg(s.z)),
            Err(e) => write!(out, "ERR {:?}", e),
        },
        "oled" => match words.next() {
            Some("on") => {
                oled::set_enabled(true);
                out.write_str("OK")
            }
            Some("off") => {
                oled::set_enabled(false);
                out.write_str("OK")
            }
            Some("cfg") => {
                let (c, r, m) = oled::config();
                let col = parse_u8(words.next(), 10).unwrap_or(c);
                let row = parse_u8(words.next(), 10).unwrap_or(r);
                let com = parse_u8(words.next(), 16).unwrap_or(m);
                oled::set_config(col, row, com);
                let (c, r, m) = oled::config();
                write!(out, "OK column {} row {} com {:02x}", c, r, m)
            }
            _ => out.write_str("ERR oled on|off|cfg C R M"),
        },
        "play" => match words.next() {
            None => {
                let _ = out.write_str("tunes:");
                for t in buzzer::TUNES.iter() {
                    let _ = write!(out, " {}", t.name);
                }
                Ok(())
            }
            Some("stop") => {
                buzzer::stop();
                out.write_str("OK")
            }
            Some(name) => match buzzer::find(name) {
                Some(t) => {
                    buzzer::play(t);
                    out.write_str("OK")
                }
                None => write!(out, "ERR no tune '{}'", name),
            },
        },
        "tone" => {
            let hz = words.next().and_then(|w| w.parse::<u32>().ok());
            let ms = words.next().and_then(|w| w.parse::<u32>().ok()).unwrap_or(500).min(10_000);
            match hz {
                Some(hz) if (20..=20_000).contains(&hz) => {
                    buzzer::tone(hz, ms);
                    out.write_str("OK")
                }
                _ => out.write_str("ERR tone HZ (20..20000) [MS]"),
            }
        }
        "sweep" => {
            let mut number = || words.next().and_then(|w| w.parse::<u32>().ok());
            let (from, to) = (number(), number());
            let ms = number().unwrap_or(150);
            match (from, to) {
                (Some(from), Some(to))
                    if buzzer::SWEEP_HZ.contains(&from)
                        && buzzer::SWEEP_HZ.contains(&to)
                        && buzzer::SWEEP_MS.contains(&ms) =>
                {
                    buzzer::sweep(from, to, ms);
                    out.write_str("OK")
                }
                _ => out.write_str("ERR sweep FROM TO (100..8000 Hz) [MS] (5..10000)"),
            }
        }
        "off" => {
            then = Then::Off;
            out.write_str("OK switching off")
        }
        "reboot" => {
            then = Then::Reboot;
            out.write_str("OK rebooting")
        }
        "boot" => {
            then = Then::Bootloader;
            out.write_str("OK bootloader")
        }
        other => write!(out, "ERR unknown command '{}', try help", other),
    };
    let _ = r;
    then
}
