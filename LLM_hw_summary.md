# 40c3 badge

## Power

### LiPo charger with powerpath (load sharing)

Cost-reduced replacement for the BQ24073 used on another badge (~$0.54 -> ~$0.11 at qty 100).
The badge runs from USB even when the battery is flat or missing.

```
VBUS ──┬──►|── D2 B5819W ─────────────┬──── VSYS
       ├── U2 TP4054 VCC (C19 10µ)    │ S
       │   PROG ── R20 3.3k ── GND    ├── Q1 AO3401A
       │   CHRG ── D5 red ── R23 10k ── VSYS
       │   BAT ──┬── LIPO+ (C20 10µ)  │ D
       │         └────────────────────┘
       ├── Q1 gate ── R21 100k ── GND
       └── D4 white ── R22 10k ── GND   (USB present)
```

- USB present: Q1 gate = 5 V -> Q1 off; VSYS fed from VBUS through D2 (VSYS ≈ VBUS − 0.35 V ≈ 4.6–4.9 V).
  Loads on VSYS bypass the battery. The OLED is an exception: Q5 feeds it from LIPO+,
  so the OLED must be powered off during charging to avoid interfering with termination.
- USB absent: R21 pulls the gate low -> Q1 on, battery feeds VSYS (≤ 85 mΩ drop).
- Current schematic: R20 = **3.3 kΩ**, between U2 PROG (pin 5) and GND. The
  [JSMSEMI TP4054 datasheet](https://www.lcsc.com/datasheet/C5381776.pdf), page 3,
  explicitly lists 3.3 kΩ → 300 mA (`I_CHG ≈ 1000 / R_PROG` in amperes/ohms gives 303 mA).
  For the selected **400 mAh protected cell**, this is approximately **0.75C**.
  Cell capacity and protection alone do not establish its allowed charge rate; the cell must
  support at least this charging current. No resistor change has been made.
- Charge termination is nominally one tenth of programmed current, approximately **30 mA**.
  The charger measures total BAT-pin current, including any OLED load, rather than cell
  current alone. Its thermal regulation can reduce actual charging current; at 5 V input,
  3.6 V battery and 300 mA, charger dissipation is approximately 0.42 W. Actual temperature
  depends on the PCB copper and ambient conditions.
- Red LED (D5) = charging (TP4054 CHRG, open drain). White LED (D4) = USB present.
- Compared to the BQ24073: no input current limit, no OVP (TP4054 abs max 7 V), float voltage
  4.16–4.28 V instead of ±0.5 %, no safety timer / NTC. B5819W reverse leakage drains a few µA
  from the battery when unplugged (to verify in its datasheet).

| Ref | Part | LCSC |
|---|---|---|
| U2 | TP4054 (JSMSEMI) | C5381776 (Extended) |
| Q1 | AO3401A | C15127 |
| D2 | B5819W | C8598 |
| R20 / R21 / R22,R23 | 3.3k / 100k / 10k | C25890 / C25741 / C25744 |
| C19, C20 | 10µ 0603 | C96446 |
| D4 / D5 | white / red 0603 LED | C2290 / C2286 |

### 3.3 V LDO with button power-on / MCU hold

U5 (TPSPX3819M5-L-3-3, C5370980) EN is diode-ORed from three sources; the button has its own
node that the MCU reads through Q4.

```
VSYS ─ SW102 ─ PWR_BTN ─┬─►|─┐ D6 (BAV70, dual common cathode)
                        ├ R42 100k ─ GND
                        └ Q4 2N7002 gate ── drain: PWR_BTN_N → PA12
VBUS ───────────────────►|─┤
PA5 (PWR_HOLD) ── D7 ───►|─┴── 3V3_EN → U5 EN (R41 1M to GND)
```

- Button press -> PWR_BTN = VSYS -> EN high -> LDO on.
- USB plugged in -> VBUS through D6 -> LDO on (replaces the old BQ24073 PGOOD path, Q3/R3 removed).
- MCU holds itself on by driving PA5 high (≈ 2.7 V on EN after D7; EN threshold is 1.1 V min,
  EN input current is specified at 27 V, so 5 V from VBUS is fine).
- PA5 and PA12 never see VSYS/VBUS; the diodes also stop EN from back-feeding the button node,
  so the button can be read while the MCU holds the LDO on.

Firmware:
1. At boot, set PA5 high immediately (the button is still held).
2. PA12: input with internal pull-up (no external one). Reads **low while the button is pressed**;
   usable as a wake-up source.
3. Power-off: drive PA5 low. The LDO switches off once the button is released, but not while USB
   is plugged in.

| Ref | Part | LCSC |
|---|---|---|
| D6 | BAV70 | C68978 (Basic) |
| D7 | 1N4148W | C81598 (Basic) |
| Q4 | 2N7002 | C8545 (Basic) |
| R41 | 1M | C26083 |
| R42 | 100k | C25741 (Basic) |

### USB presence detection

Q9 provides an active-low USB presence input on **PB7** (also UART0 TX, test point TP1 "UART_DBG"). This detects USB power, not the
charger's instantaneous charging state; the OLED stays off for the entire USB connection,
including after charge termination and during automatic recharge.

```
VBUS ── Q9 gate (2N7002)
GND ─── Q9 source
VDD ── R51 47k ──┬── USB_PRESENT_N → PB7 (TP1)
                 └── Q9 drain
```

- USB connected: Q9 on → PB7 low. USB disconnected: Q9 off → R51 pulls PB7 high.
- Existing R21 (100k from VBUS to GND) also discharges Q9's gate after USB removal.
- The GPIO pull-up uses VDD, so the input is not pulled to 5 V or to a live battery rail
  while the MCU is unpowered. Q9 uses the same part as Q4/Q6.
- PB7 is also UART0 TX (TP1). The firmware does not log there; PB7 is only an input.
- Firmware: configure PB7 as a digital input, read it before enabling the OLED, and monitor
  it while operating. Low means inhibit OLED power. On USB insertion, send display-off and
  then drive PA13 low. Do not enable the display at boot before checking this input.
- Q9 and R51 are connected using labels in the schematic. Their PCB placement and routing
  still need updating.

| Ref | Part | LCSC |
|---|---|---|
| Q9 | 2N7002, SOT-23 | C8545 |
| R51 | 47k, 0402 | C25792 |

## Display

Wisevision X032-6032TSWAG02-H14, 0.32" 60×32 PMOLED, SSD1315, I²C (LCSC C18723006).

- Footprint: `Critbit_lib:OLED-SMD_X032-6032TSWAG02-H14_FlatFPC`
  (model `${CBIT_ROOT}/critbit-lib/3D/OLED-SMD_X032-6032TSWAG02-H14_FlatFPC.step`).
- Drawn as a front-side part: **place it, then flip to the bottom**. The display face (polarizer)
  sits on the PCB and is seen through the Edge.Cuts window (8.06 × 4.82 mm viewing area, r0.5).
- FPC lies flat: it leaves the panel 0.7 mm above the board (bonded on the glass ledge) and bends
  down onto the pads. Contacts are on both sides of the FPC end.
- Pads: 14 × 0.38 × 3.0 mm at 0.62 mm pitch, extending 1 mm past the FPC tip for hand soldering.
- **Verify before ordering:** pin 1 (C2P) is on +x (right end of the pad row, front view), derived
  from the datasheet front view. The easyeda footprint has pin 1 at the other end (different model
  frame). Check against a physical module.

### Driver circuit (datasheet 3.3.2, I²C with internal charge pump)

```
LIPO+ ──┬── R43 47k ──┐
        └── Q5 AO3401A S   G ── OLED_VBAT_G ── Q6 2N7002 D
                       D ── OLED_VBAT → U4 VBAT (C8 10µ, C26 100n)
PA13 (OLED_PWR) ── Q6 G, R44 47k to GND
```

- VBAT (charge-pump supply) is switched, as the datasheet requires ("add Electronic Switch circuit,
  otherwise leak current"). Q1/Q2 FDN338P/FDN335N replaced by AO3401A/2N7002 (Basic, already used).
- **Keep the OLED off while charging:** send display-off, then drive PA13 low to open Q5.
  Display-off alone does not disconnect its battery supply. See the review requirements below.
- VBAT is fed from **LIPO+, not VSYS**: VBAT abs max is 4.3 V (recommended 3.5–4.2 V) and VSYS
  reaches ~4.9 V on USB. LIPO+ is capped at 4.28 V by the TP4054. Below ~3.5 V battery the panel is
  out of spec. Firmware must turn the badge off below **3.6 V LIPO+**, before reaching that limit.
- VDD = `3V3_SYS` (must equal MCU I/O voltage). I²C pull-ups R45/R46 4.7k to 3V3_SYS.
- RES#: R19 3k pull-up + C48 1 µF -> ~3 ms power-on reset (no GPIO used).
- Caps per datasheet: C43/C45 flying 1 µF, C28 VCOMH 2.2 µF, C47 VDD 4.7 µF + C15 100n,
  C24 VCC 10 µF/25 V (kept; ≈ 4.7 µF effective under 7–9 V DC bias) + C42 100n, R24 IREF 560k.

Firmware power sequence (datasheet 4.2):
- Up: VDD on -> display off command -> init -> clear -> **PA13 high** (VBAT on) -> 100 ms -> display on.
- Down: display off -> **PA13 low** -> 100 ms -> VDD off. VDD must never go down before VBAT.

| Ref | Part | LCSC |
|---|---|---|
| Q5 | AO3401A | C15127 |
| Q6 | 2N7002 | C8545 |
| R43, R44 | 47k 0402 | C25792 |
| R45, R46 | 4.7k 0402 | C25900 |
| C43, C45, C48 | 1 µF 25 V 0402 | C52923 |
| C28 | 2.2 µF 16 V 0603 | C23630 |
| C47 | 4.7 µF 16 V 0603 | C19666 |

### Battery sensing

```
OLED_VBAT ── R49 47k ──┬── VBAT_SENSE → PA14 (AIN4)
                       ├── R50 47k ── GND
                       └── C49 100n ── GND
```

- The divider hangs off `OLED_VBAT` (LIPO+ switched by Q5), so it draws nothing while the OLED
  supply is off and nothing at all when the badge is off. No extra switch, no back-feeding of the
  unpowered MCU pin. To read the battery with the display off, turn PA13 on briefly (VDD on,
  display off is a legal state). Q5 drop at OLED current is a few mV.
- 47k/47k: 45 µA while OLED_VBAT is on (negligible next to BLE RX + OLED).
  1M/1M was rejected: the CH58x GPIO leakage spec is ±3 µA max, which over a 500k source is up
  to ±1.5 V of error. 47k/47k bounds it to ±70 mV worst case (typical leakage is nA).
- Ratio 1/2: 4.28 V max -> 2.14 V. Use ADC PGA -6 dB (range up to 3.15 V) with the input buffer on.
  Vref = VINTA = 1.05 V ±1.5 %; calibrate per board if the gauge needs to be accurate.
  C49 supplies the sample-and-hold charge; take a dummy conversion first.
- Required cutoff: **turn the badge off when LIPO+ is below 3.6 V**; refuse normal operation
  at boot if already below that threshold. Measure with Q5 briefly enabled and the panel
  commanded off, then disable Q5 again if charging. Account for ADC/divider error and load
  sag, and add restart hysteresis to avoid repeated power cycling.
- Shutdown order: display-off → PA13 low → required display power-down delay → PA5 low.
  On battery, releasing PWR_HOLD removes the MCU supply once the button is released.
  While USB is connected, D6 holds U5 enabled, so firmware can stop application activity
  and disable the OLED but cannot physically remove the 3.3 V rail.

## Audio

Magnetic buzzer (SMD9032, 16 Ω, 2.7 kHz resonance, 2.5–4.5 V) switched low-side by two
AO3400A in parallel (wired-OR), one per timer:

```
VSYS ── R47 10Ω 1206 ── BUZ_P ── BUZZER ── BUZ_N ──┬── Q7 drain   (gate PA9  / TMR0, R25 100k)
                          └──|◄── D8 B5819W ───────┤
                                                   └── Q8 drain   (gate PA10 / TMR1, R48 100k)
```

- R47 keeps the coil under its 4.5 V rating when VSYS is 4.9 V on USB (worst-case 0.18 W at 50 %
  duty, hence 1206). D8 is the flyback diode.
- Firmware options:
  - one tone on TMR0 (PA9) or TMR1 (PA10), the other pin held low;
  - two hardware voices, one per timer; use narrow pulses (10–25 % duty) so the OR-mix approaches
    a sum;
  - PWM-DAC on TMR1 with DMA (ring buffer, `RB_TMR_PWM_REPEAT`), samples synthesised on the fly
    (N oscillators mixed in software), PA9 held low. TMR0 can also do PWM-DAC through its 8-entry
    FIFO and the FIFO-half interrupt, but without DMA it is sensitive to BLE interrupt latency.
- The PWMx block (PWM4–11) is not usable for music: shared 8-bit divider/period, lowest tone
  ≈ 915 Hz at 60 MHz.
- PA9 is also UART1 TX; firmware logs over USB CDC; UART0 TX (PB7, TP1) is USB_PRESENT_N and unused for logs.

## 32 kHz clock

No 32 kHz crystal: the LSI (internal RC) is used. PA10/PA11 are free for TMR1/TMR2.
The badge scans BLE continuously, so the extra LSI-related RX window widening is irrelevant;
sleep current with LSI is the same as with LSE (0.3 vs 0.4 µA).
Firmware (papajbadge-rs / ch58x-hal) must be changed, otherwise BLE timing has no clock:
- don't call `.enable_lse()`; select `Clock32KSrc::LSI`;
- `ch58x-hal/src/ble/mod.rs`: `SelRTCClock` to an internal option and `rcCB` to a wrapper around
  `Lib_Calibration_LSI` (call it periodically / on temperature change).

## Schematic review decisions (2026-11-17)

The original Q5/Q6 OLED power switch is retained; the proposed OLED LDO rework was reverted.
These are design decisions and requirements, not completed bench validation.

1. **AE1 antenna:** the same antenna has given good range in another design (user observation).
   Retain the present antenna circuit for this revision. That is useful practical evidence,
   but the new board's ground plane, feed and surrounding parts can change RF performance;
   range on this assembled badge remains to be checked.
2. **Low battery:** the badge must be off below **3.6 V LIPO+**. Implement both a boot check
   and runtime monitoring with the existing switched R49/R50 ADC divider. This is a firmware
   requirement, not a hardware cutoff already implemented by the schematic.
3. **Charging with OLED:** do not keep the OLED powered while charging the cell. Its supply
   comes directly from LIPO+ and can prevent or delay the approximately 30 mA termination
   threshold being reached. Drive PA13 low to switch off Q5, rather than relying only on a
   display-off command. **Q9/R51 now detect USB presence on PB7 (`USB_PRESENT_N`)**;
   firmware must inhibit the OLED whenever PB7 is low. This conservatively covers charging,
   charge completion and automatic recharge without needing a CHRG connection.
4. **Planned verification:** the user will verify original review finding 4 on another device
   today (2026-11-17). Result pending; the subject of that original numbered finding needs
   clarification before this can be treated as a specific test or a resolved issue.
5. **Accepted risk:** the user accepts the risk in original review finding 5 for this revision.
   The subject of that finding needs clarification; this records the decision without
   claiming that an unidentified electrical concern has been resolved.
6. **Battery and charging:** the selected cells include battery protection and have **400 mAh**
   capacity (user specification). Current R20 = **3.3 kΩ** programs approximately **300 mA
   (0.75C)**, with approximately **30 mA** termination current. Cell protection is the backup;
   firmware still enforces the 3.6 V operating cutoff. Confirm the cell's permitted charging
   current against its specification; capacity alone does not establish it.
7. **Old BOM:** `jlcpcb/production_files/BOM-papajbadge.csv` has been removed. Regenerate a
   BOM from the final schematic for assembly; the remaining manufacturing files are not
   validated as current by that deletion.

## Open items

- Implement and verify the 3.6 V cutoff and OLED-off USB policy above, using PB7
  (`USB_PRESENT_N`). Place and route Q9/R51 on the PCB.
- Record today's bench result and identify original findings 4 and 5.
- Check AE1 range on this board after assembly.
- Confirm the protected 400 mAh cell allows approximately 300 mA charging; check charger
  temperature on the assembled PCB.
- Current netlist confirms P1 is the battery connector (pin 2 = LIPO+, pin 1 = GND) and
  J100 pin 1 is on VDD; the previous README open items for these were stale.
- PA15 remains unused; PA4 is unused too (USB_PRESENT_N is on PB7), and PB4 is `ACC_INT`.

## MCU pin use (CH582F)

| Pin | Net | Use |
|---|---|---|
| PA5 | PWR_HOLD | high = keep LDO on |
| PA8 | LED_STA | status LED |
| PA9 | SPK_MSB | buzzer channel A (TMR0) |
| PA10 | SPK_B | buzzer channel B (TMR1, DMA-capable) |
| PA11 | — | free (TMR2, DMA-capable) |
| PA12 | PWR_BTN_N | power button, low = pressed (internal pull-up) |
| PA13 | OLED_PWR | high = OLED VBAT on (also powers the battery divider) |
| PA14 | VBAT_SENSE | battery voltage / 2, AIN4 |
| PB4 | ACC_INT | MSA3S02 INT1 (push-pull by default, polarity via reg 0x20) |
| PB7 | USB_PRESENT_N | USB present = low (also UART0 TX on TP1, not used for logs) |
| PB12/PB13 | SDA/SCL | OLED 0x3C, MSA3S02 0x62 |
| PA4 | — | free |
| PA15 | — | free |
# citizenbadge
# citizenbadge
