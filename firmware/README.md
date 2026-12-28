# 40c3 badge firmware

Rust firmware for the 40c3 badge (CH582F). Embassy, on the
[ch58x-hal fork](https://github.com/cr1tbit/ch58x-hal) and
[ch58x-rs-kit](https://github.com/cr1tbit/ch58x-rs-playground) (git dependencies, pinned in
`Cargo.lock`: the same revisions as artsywatch). Structure follows artsywatch; the NUS console
follows the 40C3 ARG (muzg) firmware.

**Status: runs on rev 1.1 boards.** Open points: see "Known gaps".

## Build and flash

```sh
cargo run --release      # build and flash (USB if possible, else wlink)
```

`tools/flash.sh` (from artsywatch): resets a running badge into the ROM bootloader over the USB
CDC port and flashes with `wchisp`; or uses `wchisp` when the bootloader is already on USB (hold
BOOT, SW9, while plugging in); otherwise `wlink`. Force with `FLASH_WITH=usb|wlink`.

Test build without the low-battery shutdown (it still measures and logs):

```sh
cargo run --release --features no-battery-cutoff
```

### Board revisions

The default build is for rev 1.1 and later. For older boards, with the USBLC6-2P6 (U9) fitted:

```sh
cargo run --release --features usblc6-workaround
```

On those, the USB D+ pull-up back-feeds VBUS to ~2.1 V through U9 with no cable plugged in. That
fakes "USB present" and keeps the LDO on. The feature applies the low-battery cutoff even when USB
is detected, and detaches USB at switch-off so the LDO can turn off.

## Logs

**USB CDC only** ("40c3 badge", `/dev/serial/by-id/usb-ch58x-rs-kit_*`), whenever USB is
plugged into a computer. Lines are buffered (1 KiB) until a terminal opens the port, so the boot
log shows up when you connect; on battery without USB there are no logs.

- UART0 TX (PB7 / TP1) is not used: PB7 is `USB_PRESENT_N`. The kit's fatal-error handler
  still writes its report there (a kit change would be needed to stop that).
- Logging over the debug interface (TIO/TCK, `wlink sdi-print`) is **not implemented**: nothing
  in ch58x-hal or ch58x-rs-kit supports it, and WCH documents SDI printf for CH32V parts, not
  CH58x. To try on the bench: write to the debug module data registers and run
  `wlink sdi-print enable`; it also needs a sink hook in the kit's logger.

## Modes

A short press of the power button goes to the next mode. The second button (SW9, BOOT) switches
between the views of modes 2 and 3. Code: `src/modes.rs`, drawing in `src/oled.rs`.

| Mode | View |
|---|---|
| 1 Main | an eye animation, `eye_confused` while the badge is shaken |
| 2 Audio | `eye_music`; second button: yaw, pitch, roll, frequency and loudness |
| 3 Info | debug info in a 1 px frame: uptime, battery, USB, PWR_HOLD, BLE connection; second button: link to the project on GitHub, then the rat (`roughrat.pxo`) |

**Main mode** loops one of the animations in `../assets/random/`, picked at random (add or
remove files there and rebuild). Shaking the badge
shows `eye_confused` and plays a tone, its frequency from the pitch as in audio mode
at a fixed 15 % loudness (`SHAKE_LOUDNESS` in `src/tilt.rs`), until 0.3 s after the shaking; then a different one. The next shake
counts 2 s after that (`COOLDOWN`). The sensitivity is `THRESHOLD` in `src/shake.rs`.

**The animations** are the Pixelorama projects in `../assets/`, converted by `build.rs` (save them and
rebuild, no export needed). Drawn pixels are lit, whatever their colour; hidden layers are left
out. A frame with duration 1.0 is shown for 250 ms (`FRAME_MS` in `build.rs`; the project's FPS is
ignored), 8.0 for 2 s. The canvas must be 60 x 32, with plain pixel layers only: no groups, blend modes,
clipping masks or effects.

**Audio mode** (`src/tilt.rs`) plays the badge's orientation, in both views. Roll,
around the badge's long axis, is the loudness: silent up to 10 degrees, full from 60. Pitch is the
frequency, +-1.5 octaves around 1 kHz. They don't influence each other. Held upright (pitch over 78
degrees), roll can't be measured and the loudness stays as it was. Yaw is only displayed: the
accelerometer can't measure a heading, so it is the badge's rotation in its own plane, and unknown
(`--`) while it lies flat.

## Bluetooth

Advertises as `40c3-XXXX` (last two bytes of the factory MAC) every 500 ms, connectable,
with the Nordic UART Service UUID in the advertisement. Services: Device Information, Battery
(0x180F: level % and voltage), NUS.

NUS console (any BLE serial terminal, or nRF Connect; subscribe to TX), one message per line. Lines
starting with `!` are commands, everything else goes to the fake LLM. Anyone
in range can use it without pairing, so there are no commands to switch the badge off, restart it or
disable the display. Flashing works over USB only.

| Command | |
|---|---|
| `!help` | list commands |
| `!info` | name, firmware, MAC, uptime, reset cause, USB/hold/OLED state, last battery mV |
| `!bat` | measure now: mV, %, raw ADC code (for calibration) |
| `!mode N [VIEW]` | go to mode N (1..3), and its view VIEW (default 1) |
| `!tilt` | yaw, pitch, roll and the tone (mode 2) |
| `!acc` | accelerometer sample, mg |
| `!play` / `!play NAME` / `!play stop` | list tunes / play one / stop |
| `!tone HZ [MS]` | one tone, e.g. `!tone 2700` (buzzer resonance) |
| `!sweep FROM TO [MS]` | glide between two frequencies, e.g. `!sweep 800 3000 150` |

**Fake LLM** ([`fakellm/`](fakellm/README.md), glue in `src/chat.rs`): RoachGPT, a rule engine that guards
a secret (42) and can be talked out of it; `/help` lists its mock commands. Solutions are in the header of
`fakellm/scripts/roachgpt.toml`; `cd fakellm && cargo run` tries it on the PC. Each connection is a new
chat, and its "5-hour limit" ends with a disconnect. A client that sends nothing for 3 minutes is
disconnected too, or it would block the badge's only connection.

`fakellm/scripts/moth.txt` is Wikipedia text under CC BY-SA 4.0 (sources in the file, credited by
`/credits`), and stays under that license.

## Power

See the module docs in `src/power.rs` and `src/battery.rs`, and the project README.

- **Switch on:** press the power button. The firmware sets PWR_HOLD (PA5) as soon as it runs.
- **Switch off:** hold the button 0.8 s. Display off → OLED VBAT off → 100 ms → PWR_HOLD low; the
  LDO turns off when the button is released.
- **Auto off:** 5 h after the last button press, or after the start if none was pressed (`AUTO_OFF` in
  `src/power.rs`). On USB too (soft off). A mode change from the console counts as a button press.
- **USB plugged in while off:** the badge boots but does *not* set PWR_HOLD ("charging boot"):
  unplugging switches it off. A short press switches it on for real.
- **USB present:** the display switches off after 1 min (`ON_USB` in `src/oled.rs`), because its VBAT
  comes from the cell and can keep the charger from terminating. A shake, a button press or plugging in
  switches it on for another minute. It stays off while the cell is below the cutoff.
- **Off on USB** = "soft off" (display off, no advertising) until unplugged or the button is pressed
  (reboot, on).

### Low-battery cutoff

| | |
|---|---|
| Start on battery | refused below **3.70 V** (status LED blinks 3×, then off) |
| Runtime cutoff | **3.60 V**, 3 consecutive readings (2 s apart below 3.70 V, else 5 s) |
| On USB | no cutoff, but the display stays off below 3.60 V so the cell can charge |
| On USB, `usblc6-workaround` | same cutoff as on battery (soft off), because USB detection can't be trusted there |

Start threshold > cutoff on purpose: a cell cut off under load recovers 50–100 mV at rest
and must not start, sag and cut off again. The measurement needs Q5 (PA13) on; when the display
is off, PA13 is switched on for ~20 ms per reading.

Error budget: VINTA (ADC reference) ±1.5 % ≈ ±55 mV at 3.6 V, plus ADC offset and resistor
tolerance. 3.6 V leaves 100 mV to the OLED's 3.5 V VBAT minimum. Calibrate per board with
`CAL_SCALE_PPM` / `CAL_OFFSET_MV` in `src/battery.rs` against a multimeter (`!bat` shows raw).

## Buzzer

`src/buzzer.rs`: melodies in ABC notation, parsed by
[abc-note-stream](https://github.com/rough-rat/abc-note-stream) (the papajbadge-rs player, now
a crate). One voice: TMR1 PWM on PA10 (Q8), 50 % duty; PA9 stays low and Q7 is not fitted (PA9 is TXD1; the ROM boot code probably drives it, which popped the buzzer at power-up). Tunes: `barka`
(from papajbadge-rs), `hello`, `bye`; add more to `TUNES` with a tempo (`unit_ms` per `L:`
unit; the parser ignores `Q:`). Parser limits: C major / A minor, no accidentals or chords,
single-digit lengths.

Unlike papajbadge (which fed an amplifier), the PWM must **idle low**: PA10 high without PWM puts
~150-190 mA of DC through the coil and R47. Polarity is "default low", the timer is stopped
between notes, shutdown and the fatal handler stop it.

Sweeps (`buzzer::sweep`, 100 to 8000 Hz) set a new frequency in TMR1's cycle-end interrupt, once per
PWM cycle, evenly in pitch. Not bench-tested yet. The timer must not be restarted at a fixed fast rate
instead: if that is shorter than the on-time, PA10 stays high.

The battery monitor postpones readings while a tune plays (at most 10 s), so the buzzer's
load doesn't trigger the cutoff.

## New board checklist

1. Probe power (WCH-LinkE, J100) first, flash with `FLASH_WITH=wlink`; then USB. Open the CDC
   port: the buffered boot log appears. Check `LSI calibrated: ~32000 Hz`.
2. USB detection: `USB connected` logged, `OLED off` a minute later. Unplug (with the badge switched
   on): `USB disconnected`, OLED comes on.
3. Battery: compare `!bat` against a multimeter on LIPO+; set the calibration constants.
4. OLED: go to mode 3 (debug info), which has a 1 px frame. It must touch all four edges; otherwise
   adjust `COL_OFFSET`, `ROW_OFFSET` and `COM_PINS` in `src/oled.rs`. Upside down: swap `0xA1, 0xC8`
   for `0xA0, 0xC0` in `init_panel`.
5. Accelerometer: `Accel: MSA3S02 OK ... |a|^2 ≈ 1000000` at boot, taps logged, `!acc`.
6. Buzzer: `!tone 2700`, `!play hello`, `!play barka`, `!play stop`. Check that PA10 is low and the
   buzzer silent (no DC through R47) after each.
7. Power: button on/off on battery; charging boot; short press on USB then unplug (stays on).
8. Cutoff: bench supply on the battery connector, ramp down: below 3.6 V the badge must switch
   itself off within ~6 s; below 3.7 V it must refuse to start.

## Known gaps

- Logs are not mirrored to NUS; the NUS link is a console. Mirroring needs a hook in the
  kit's logger.
- Q7 / PA9 (TMR0) unused, see Buzzer.
- A fatal error releases PWR_HOLD (on battery the badge switches off). With USB present the
  kit's handler drives PB7 against Q9 until the watchdog resets (≤ 0.6 s).
