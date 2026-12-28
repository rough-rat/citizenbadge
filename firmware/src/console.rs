//! Text console over the Nordic UART Service (any "BLE serial terminal" app, or nRF Connect).
//!
//! Anyone in range can connect, without pairing: no command here may switch the badge off, restart it
//! or make it unusable.
//!
//! One line per message (`\r` or `\n` ends it; backspace edits). Replies are sent as
//! notifications, so subscribe to the TX characteristic first. Every line is also logged.
//! A line starting with `!` is a command, everything else goes to the fake LLM (`chat`).
//!
//! ```text
//! !help                 list commands
//! !info                 name, address, firmware, uptime, reset cause, power state, battery
//! !bat                  measure the battery now: mV, %, raw ADC code (for calibration)
//! !mode N [VIEW]        go to mode N (1..3), view VIEW (default 1; mode 2 has 2, mode 3 has 3)
//! !tilt                 yaw, pitch, roll and the tone they make (mode 2 only)
//! !acc                  one accelerometer sample in mg
//! !play [NAME|stop]     play a tune (no name: list them)
//! !tone HZ [MS]         one tone (default 500 ms), e.g. `!tone 2700` (the buzzer's resonance)
//! !sweep FROM TO [MS]   glide between two frequencies (default 150 ms), e.g. `!sweep 800 3000 150`
//! ```

use core::fmt::Write as _;

use ch58x_hal as hal;
use ch58x_rs_kit::ble_periph::nus;
use ch58x_rs_kit::log;
use embassy_time::Instant;

use crate::text::Line;
use crate::chat::{self, Chat};
use crate::{accel, battery, buzzer, modes, oled, power, tilt};

pub struct Info {
    pub name: Line<20>,
    pub mac: [u8; 6],
    pub reset_cause: hal::wdog::ResetCause,
}

type Reply = Line<240>;

#[embassy_executor::task]
pub async fn console(info: Info) -> ! {
    let mut line = Line::<200>::new();
    let mut too_long = false;
    let mut chat = Chat::new(&info.mac);
    let mut session = None;
    loop {
        let packet = nus::receive().await;
        if !packet.session.is_current() {
            continue; // left over from a connection that is gone
        }
        chat::input_received();
        if session != Some(packet.session) {
            session = Some(packet.session); // new connection: drop a half-typed line
            line.clear();
            too_long = false;
            chat.reset(); // new connection, new chat
        }
        for &b in packet.bytes() {
            match b {
                b'\r' | b'\n' => {
                    if line.as_bytes().is_empty() {
                        continue;
                    }
                    log!("nus> {}", line.as_str());
                    let mut reply = Reply::new();
                    if too_long {
                        let _ = reply.write_str("ERR line too long");
                    } else if let Some(command) = line.as_str().strip_prefix('!') {
                        run(command, &info, &mut reply).await;
                    } else {
                        chat.answer(packet.session, line.as_str()).await;
                        line.clear();
                        continue;
                    }
                    too_long = false;
                    let _ = reply.write_str("\r\n");
                    if let Err(e) = nus::send(packet.session, reply.as_bytes()).await {
                        log!("NUS: reply not sent ({:?})", e);
                    }
                    line.clear();
                }
                8 | 127 => line.pop(),
                b => {
                    too_long |= line.push(b).is_err();
                }
            }
        }
    }
}

async fn run(cmd: &str, info: &Info, out: &mut Reply) {
    let mut words = cmd.split_ascii_whitespace();
    let r = match words.next().unwrap_or("") {
        "help" => out.write_str("!help !info !bat !mode N [VIEW] !tilt !acc !play [NAME|stop] !tone HZ [MS] !sweep FROM TO [MS]; anything else: chat"),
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
            if modes::set(number, words.next().map_or(1, |w| w.parse().unwrap_or(0))) {
                out.write_str("OK")
            } else {
                out.write_str("ERR no such mode or view")
            }
        }
        "tilt" => match tilt::latest() {
            Some(t) => write!(out, "yaw {:?} pitch {} roll {}: {} Hz {}%", t.yaw, t.pitch, t.roll, t.hz, t.loudness),
            None => out.write_str("ERR only in mode 2"),
        },
        "acc" => match accel::sample().await {
            Ok(s) => write!(out, "x {} y {} z {} mg", accel::mg(s.x), accel::mg(s.y), accel::mg(s.z)),
            Err(e) => write!(out, "ERR {:?}", e),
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
        other => write!(out, "ERR unknown command '{}', try !help", other),
    };
    let _ = r;
}
