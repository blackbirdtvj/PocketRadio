use crate::state::{default_frequency, Cmd, RadioState, SharedState, BAND_FM};

pub struct StubRadio {
    state: SharedState,
    tick: u64,
}

impl StubRadio {
    pub fn new(state: SharedState) -> Self {
        Self { state, tick: 0 }
    }

    pub fn apply(&mut self, cmd: Cmd) {
        let mut state = self.state.lock().unwrap();
        match cmd {
            Cmd::SetFreq(freq_10khz) => {
                log::info!("stub radio: set frequency to {freq_10khz} (10 kHz)");
                state.freq_10khz = freq_10khz;
                state.rds.clear();
            }
            Cmd::SetVolume(volume) => {
                log::info!("stub radio: set volume to {volume}");
                state.volume = volume;
            }
            Cmd::SetBand(band) => {
                log::info!("stub radio: set band to {band}");
                state.band = band;
                state.freq_10khz = default_frequency(band);
                state.rds.clear();
            }
            Cmd::SetPower(power) => {
                log::info!("stub radio: set power to {power}");
                state.power = power;
                if !power {
                    clear_status(&mut state);
                }
            }
            Cmd::AdjustVolume(_) | Cmd::SetHeadphonesDetected(_) | Cmd::SetBle(_) => {}
        }
    }

    pub fn simulate(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        let mut state = self.state.lock().unwrap();

        if !state.power {
            clear_status(&mut state);
            return;
        }

        state.rssi = 35 + (self.tick * 7 % 45) as u8;
        state.snr = 8 + (self.tick * 3 % 25) as u8;
        state.stereo = state.band == BAND_FM && state.rssi >= 45;
        state.rds = if state.stereo {
            format!("PocketRadio {:02}", self.tick % 100)
        } else {
            String::new()
        };

        log::debug!(
            "stub radio: rssi={} snr={} stereo={} rds={:?}",
            state.rssi,
            state.snr,
            state.stereo,
            state.rds
        );
    }
}

fn clear_status(state: &mut RadioState) {
    state.rssi = 0;
    state.snr = 0;
    state.stereo = false;
    state.rds.clear();
}
