use std::sync::{mpsc::Sender, Arc, Mutex};

pub const BAND_FM: u8 = 0;
pub const BAND_AM: u8 = 1;
pub const BAND_SW: u8 = 2;
pub const VOLUME_MAX: u8 = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct RadioState {
    pub freq_10khz: u16,
    pub volume: u8,
    pub band: u8,
    pub power: bool,
    pub rssi: u8,
    pub snr: u8,
    pub stereo: bool,
    pub rds: String,
}

impl Default for RadioState {
    fn default() -> Self {
        Self {
            freq_10khz: 10_150,
            volume: 10,
            band: BAND_FM,
            power: true,
            rssi: 0,
            snr: 0,
            stereo: false,
            rds: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    SetFreq(u16),
    SetVolume(u8),
    AdjustVolume(i32),
    SetHeadphonesDetected(bool),
    SetBand(u8),
    SetPower(bool),
    SetBle(bool),
}

pub type CmdSender = Sender<Cmd>;
pub type SharedState = Arc<Mutex<RadioState>>;

pub fn valid_band(band: u8) -> bool {
    matches!(band, BAND_FM | BAND_AM | BAND_SW)
}

pub fn valid_frequency(band: u8, freq_10khz: u16) -> bool {
    match band {
        BAND_FM => (8_750..=10_800).contains(&freq_10khz),
        BAND_AM => (52..=171).contains(&freq_10khz),
        BAND_SW => (230..=2_610).contains(&freq_10khz),
        _ => false,
    }
}

pub fn default_frequency(band: u8) -> u16 {
    match band {
        BAND_AM => 100,
        BAND_SW => 1_185,
        _ => 10_150,
    }
}
