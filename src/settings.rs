use esp_idf_svc::{
    nvs::{EspDefaultNvs, EspDefaultNvsPartition, EspNvs},
    sys::EspError,
};

const NAMESPACE: &str = "radio";
const BLE_ENABLED_KEY: &str = "ble_enabled";
const HEADPHONE_VOLUME_KEY: &str = "headphone_vol";
const SPEAKER_VOLUME_KEY: &str = "speaker_vol";

pub struct Settings {
    nvs: EspDefaultNvs,
    pub ble_enabled: bool,
    pub headphone_volume: u8,
    pub speaker_volume: u8,
}

impl Settings {
    pub fn load() -> Result<Self, EspError> {
        let partition = EspDefaultNvsPartition::take()?;
        let nvs = EspNvs::new(partition, NAMESPACE, true)?;
        let ble_enabled = nvs.get_u8(BLE_ENABLED_KEY)?.unwrap_or(1) != 0;
        let headphone_volume = nvs.get_u8(HEADPHONE_VOLUME_KEY)?.unwrap_or(10).min(100);
        let speaker_volume = nvs.get_u8(SPEAKER_VOLUME_KEY)?.unwrap_or(10).min(100);

        log::info!(
            "NVS read: BLE={ble_enabled}, headphone volume={headphone_volume}, speaker volume={speaker_volume}"
        );

        Ok(Self {
            nvs,
            ble_enabled,
            headphone_volume,
            speaker_volume,
        })
    }

    pub fn set_ble_enabled(&mut self, enabled: bool) -> Result<(), EspError> {
        self.nvs.set_u8(BLE_ENABLED_KEY, enabled as u8)?;
        log::info!("NVS write: BLE={enabled}");
        self.ble_enabled = enabled;
        Ok(())
    }

    pub fn volume(&self, headphones: bool) -> u8 {
        if headphones {
            self.headphone_volume
        } else {
            self.speaker_volume
        }
    }

    pub fn set_volume(&mut self, headphones: bool, volume: u8) -> Result<(), EspError> {
        if headphones {
            self.nvs.set_u8(HEADPHONE_VOLUME_KEY, volume)?;
            self.headphone_volume = volume;
        } else {
            self.nvs.set_u8(SPEAKER_VOLUME_KEY, volume)?;
            self.speaker_volume = volume;
        }
        log::info!(
            "NVS write: {} volume={volume}",
            if headphones { "headphone" } else { "speaker" }
        );
        Ok(())
    }
}
