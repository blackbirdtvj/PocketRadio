# PocketRadio firmware

ESP32-C3 BLE radio firmware with a mock Si4732 radio implementation.

## BLE control

The device advertises with the name prefix `POCKETRADIO` and service UUID
`7a4f0001-2ef3-4f35-9c2d-67f0eb13ab01`. Characteristic UUIDs use the same base,
with the identifier in the fourth hex digit of the first group (for example,
frequency is `7a4f0002-2ef3-4f35-9c2d-67f0eb13ab01`).

All multi-byte values are little-endian. **All frequencies are kHz**, including FM
(98.8 MHz is `98800`). **BLE volume is 0-100** and is mapped to the Si4732's 0-63
range by the radio implementation.

| id | Name | Length | Access | Meaning |
|---|---|---|---|---|
| 2 | `freq` | u32 | read/write/notify | Current frequency in kHz. Writes are clamped to the active band and snapped to its step grid. |
| 3 | `volume` | u8 | read/write/notify | Volume 0-100. |
| 4 | `band` | u8 | read/write/notify | Band-table index. Switching restores that band's remembered frequency, step, and mode. |
| 5 | `power` | u8 | read/write/notify | 0 = off, 1 = on. |
| 6 | `status` | 3 bytes | read/notify | RSSI u8, SNR u8, stereo u8. Notified about once per second and after tuning or band changes. |
| 7 | `rds` | UTF-8 | read/notify | RDS text; the mock provides a frequency-derived PS name on FM stations. |
| 8 | `mode` | u8 | read/write/notify | 0 = FM, 1 = AM, 2 = LSB, 3 = USB. FM is valid only on band 0; other modes require another band. LSB/USB require `SSB_ENABLED`. |
| 9 | `step` | u16 | read/write/notify | Tuning step in kHz. FM: 50, 100, 200. AM/SSB: 1, 5, 9, 10. Changing step re-snaps frequency. |
| 10 | `mute` | u8 | read/write/notify | 0 = unmuted, 1 = muted. Does not change the stored volume. |
| 11 | `seek` | i8 | read/write/notify | Write 1 = up, -1 = down, 0 = stop. Value reports the current direction. Seek wraps within the band and is unavailable in LSB/USB. |
| 12 | `rx_config` | 4 bytes | read/write/notify | Bandwidth index u8 (clamped to 0-6), AGC u8 (0-1), attenuation u8 (0-37), soft mute u8 (0-32). Bandwidth indices select 6, 4, 3, 2, 1, 1.8, 2.5 kHz in Si4732 order. Attenuation applies only with AGC off; AM bandwidth is stored but not applied in FM. |
| 13 | `caps` | u8 | read | Bit 0 mirrors `SSB_ENABLED`; reserved bits are zero. |

Every writable characteristic also supports read and notify. Notifications contain
actual state after clamping, snapping, band restoration, and seek updates. Invalid
lengths and values are rejected without panicking; values with a defined clamp are
clamped instead.

### Bands

| Index | Name | Min kHz | Max kHz | Intended default mode | Default step kHz |
|---|---|---|---|---|---|
| 0 | VHF | 64000 | 108000 | FM | 100 |
| 1 | ALL | 150 | 30000 | AM | 5 |
| 2 | MW1 | 150 | 1800 | AM | 9 |
| 3 | MW2 | 495 | 1701 | AM | 9 |
| 4 | MW3 | 1700 | 3500 | AM | 5 |
| 5 | 90M | 3000 | 3500 | AM | 5 |
| 6 | 75M | 3500 | 4000 | AM | 5 |
| 7 | 60M | 4000 | 5100 | AM | 5 |
| 8 | 49M | 5000 | 7000 | AM | 5 |
| 9 | 41M | 7000 | 9000 | AM | 5 |
| 10 | 31M | 9000 | 11000 | AM | 5 |
| 11 | 25M | 11000 | 13000 | AM | 5 |
| 12 | 22M | 13500 | 13900 | AM | 5 |
| 13 | 19M | 15100 | 15900 | AM | 5 |
| 14 | 16M | 17400 | 18100 | AM | 5 |
| 15 | 15M | 18900 | 19100 | AM | 5 |
| 16 | 13M | 21500 | 21900 | AM | 5 |
| 17 | 11M | 25600 | 26100 | AM | 5 |
| 18 | 160M | 1800 | 2000 | LSB | 1 |
| 19 | 80M | 3500 | 4000 | LSB | 1 |
| 20 | 40M | 7000 | 7300 | LSB | 1 |
| 21 | 30M | 10000 | 10200 | LSB | 1 |
| 22 | 20M | 14000 | 14400 | USB | 1 |
| 23 | 17M | 18000 | 18200 | USB | 1 |
| 24 | 15M | 21000 | 21500 | USB | 1 |
| 25 | 12M | 24800 | 25000 | USB | 1 |
| 26 | 10M | 28000 | 29700 | USB | 1 |
| 27 | CB | 25000 | 28000 | AM | 10 |

Band 0 defaults to 98800 kHz. Other bands default to their midpoint snapped to the
step grid. While `SSB_ENABLED` is false, bands 18-26 effectively default to AM.

Each band remembers frequency, step, and mode. Band memory, last band, and volume
are persisted through NVS with a 10-second debounce.

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --workspace -- -D warnings
cargo build --release
```
