use std::sync::Arc;

use esp32_nimble::{
    cpfd::{ChrFormat, ChrUnit, Cpfd},
    utilities::{mutex::Mutex, BleUuid},
    uuid128, BLECharacteristic, BLEServer, DescriptorProperties, NimbleProperties, OnWriteArgs,
};

use crate::state::{
    valid_band, valid_frequency, Cmd, CmdSender, RadioState, SharedState, VOLUME_MAX,
};

pub const SERVICE_UUID: BleUuid = uuid128!("7a4f0001-2ef3-4f35-9c2d-67f0eb13ab01");
pub const FREQ_UUID: BleUuid = uuid128!("7a4f0002-2ef3-4f35-9c2d-67f0eb13ab01");
pub const VOLUME_UUID: BleUuid = uuid128!("7a4f0003-2ef3-4f35-9c2d-67f0eb13ab01");
pub const BAND_UUID: BleUuid = uuid128!("7a4f0004-2ef3-4f35-9c2d-67f0eb13ab01");
pub const POWER_UUID: BleUuid = uuid128!("7a4f0005-2ef3-4f35-9c2d-67f0eb13ab01");
pub const STATUS_UUID: BleUuid = uuid128!("7a4f0006-2ef3-4f35-9c2d-67f0eb13ab01");
pub const RDS_UUID: BleUuid = uuid128!("7a4f0007-2ef3-4f35-9c2d-67f0eb13ab01");

const INVALID_LENGTH: u8 = esp_idf_svc::sys::BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN as u8;
const INVALID_VALUE: u8 = esp_idf_svc::sys::BLE_ATT_ERR_VALUE_NOT_ALLOWED as u8;
const COMMAND_FAILED: u8 = esp_idf_svc::sys::BLE_ATT_ERR_UNLIKELY as u8;
const RDS_MAX_BYTES: usize = 64;

type Characteristic = Arc<Mutex<BLECharacteristic>>;

#[derive(Clone)]
pub struct RadioGatt {
    freq: Characteristic,
    volume: Characteristic,
    band: Characteristic,
    power: Characteristic,
    status: Characteristic,
    rds: Characteristic,
}

impl RadioGatt {
    pub fn create(
        server: &mut BLEServer,
        initial: &RadioState,
        commands: CmdSender,
        state: SharedState,
    ) -> Self {
        let service = server.create_service(SERVICE_UUID);
        let mut service = service.lock();
        let read_write_notify =
            NimbleProperties::READ | NimbleProperties::WRITE | NimbleProperties::NOTIFY;

        let freq = service.create_characteristic(FREQ_UUID, read_write_notify);
        let volume = service.create_characteristic(VOLUME_UUID, read_write_notify);
        let band = service.create_characteristic(BAND_UUID, read_write_notify);
        let power = service.create_characteristic(POWER_UUID, read_write_notify);
        let status = service.create_characteristic(STATUS_UUID, NimbleProperties::NOTIFY);
        let rds = service.create_characteristic(RDS_UUID, NimbleProperties::NOTIFY);

        add_descriptors(&freq, b"Frequency", Some(ChrFormat::Uint16));
        add_descriptors(&volume, b"Volume", Some(ChrFormat::Uint8));
        add_descriptors(&band, b"Band", Some(ChrFormat::Uint8));
        add_descriptors(&power, b"Power", Some(ChrFormat::Uint8));
        add_descriptors(&status, b"Status", None);
        add_descriptors(&rds, b"RDS", Some(ChrFormat::Utf8s));

        let freq_commands = commands.clone();
        let freq_state = state;
        freq.lock().on_write(move |args| {
            let Some(value) = exact_u16(args) else {
                return;
            };
            let band = freq_state.lock().unwrap().band;
            if !valid_frequency(band, value) {
                log::warn!("rejecting frequency {value} for band {band}");
                args.reject_with_error_code(INVALID_VALUE);
                return;
            }
            send_command(args, &freq_commands, Cmd::SetFreq(value));
        });

        let volume_commands = commands.clone();
        volume.lock().on_write(move |args| {
            let Some(value) = exact_u8(args) else {
                return;
            };
            if value > VOLUME_MAX {
                log::warn!("rejecting volume {value}");
                args.reject_with_error_code(INVALID_VALUE);
                return;
            }
            send_command(args, &volume_commands, Cmd::SetVolume(value));
        });

        let band_commands = commands.clone();
        band.lock().on_write(move |args| {
            let Some(value) = exact_u8(args) else {
                return;
            };
            if !valid_band(value) {
                log::warn!("rejecting band {value}");
                args.reject_with_error_code(INVALID_VALUE);
                return;
            }
            send_command(args, &band_commands, Cmd::SetBand(value));
        });

        let power_commands = commands;
        power.lock().on_write(move |args| {
            let Some(value) = exact_u8(args) else {
                return;
            };
            let enabled = match value {
                0 => false,
                1 => true,
                _ => {
                    log::warn!("rejecting power value {value}");
                    args.reject_with_error_code(INVALID_VALUE);
                    return;
                }
            };
            send_command(args, &power_commands, Cmd::SetPower(enabled));
        });

        let gatt = Self {
            freq,
            volume,
            band,
            power,
            status,
            rds,
        };
        gatt.set_initial(initial);
        gatt
    }

    pub fn sync_changed(&self, previous: &RadioState, current: &RadioState) {
        if previous.freq_10khz != current.freq_10khz {
            update(&self.freq, &current.freq_10khz.to_le_bytes());
        }
        if previous.volume != current.volume {
            update(&self.volume, &[current.volume]);
        }
        if previous.band != current.band {
            update(&self.band, &[current.band]);
        }
        if previous.power != current.power {
            update(&self.power, &[current.power as u8]);
        }
        if (previous.rssi, previous.snr, previous.stereo)
            != (current.rssi, current.snr, current.stereo)
        {
            update(&self.status, &status_bytes(current));
        }
        if previous.rds != current.rds {
            update(&self.rds, rds_bytes(&current.rds));
        }
    }

    fn set_initial(&self, state: &RadioState) {
        self.freq.lock().set_value(&state.freq_10khz.to_le_bytes());
        self.volume.lock().set_value(&[state.volume]);
        self.band.lock().set_value(&[state.band]);
        self.power.lock().set_value(&[state.power as u8]);
        self.status.lock().set_value(&status_bytes(state));
        self.rds.lock().set_value(rds_bytes(&state.rds));
    }
}

fn add_descriptors(characteristic: &Characteristic, name: &[u8], format: Option<ChrFormat>) {
    let mut characteristic = characteristic.lock();
    characteristic
        .create_descriptor(BleUuid::Uuid16(0x2901), DescriptorProperties::READ)
        .lock()
        .set_value(name);

    if let Some(format) = format {
        characteristic.cpfd(Cpfd {
            format,
            exponent: 0,
            unit: ChrUnit::Unitless,
            name_space: 1,
            description: 0,
        });
    }
}

fn exact_u8(args: &mut OnWriteArgs) -> Option<u8> {
    match args.recv_data() {
        [value] => Some(*value),
        data => {
            log::warn!("rejecting {}-byte write, expected 1 byte", data.len());
            args.reject_with_error_code(INVALID_LENGTH);
            None
        }
    }
}

fn exact_u16(args: &mut OnWriteArgs) -> Option<u16> {
    match args.recv_data() {
        [low, high] => Some(u16::from_le_bytes([*low, *high])),
        data => {
            log::warn!("rejecting {}-byte write, expected 2 bytes", data.len());
            args.reject_with_error_code(INVALID_LENGTH);
            None
        }
    }
}

fn send_command(args: &mut OnWriteArgs, commands: &CmdSender, command: Cmd) {
    if commands.send(command).is_err() {
        log::error!("radio command queue is disconnected");
        args.reject_with_error_code(COMMAND_FAILED);
    }
}

fn status_bytes(state: &RadioState) -> [u8; 4] {
    [state.rssi, state.snr, state.stereo as u8, 0]
}

fn rds_bytes(rds: &str) -> &[u8] {
    let mut len = rds.len().min(RDS_MAX_BYTES);
    while !rds.is_char_boundary(len) {
        len -= 1;
    }
    &rds.as_bytes()[..len]
}

fn update(characteristic: &Characteristic, value: &[u8]) {
    characteristic.lock().set_value(value).notify();
}
