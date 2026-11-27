use esp_idf_svc::{
    nvs::{EspDefaultNvs, EspDefaultNvsPartition, EspNvs},
    sys::EspError,
};

const NAMESPACE: &str = "radio";
const BLE_ENABLED_KEY: &str = "ble_enabled";

pub struct Settings {
    nvs: EspDefaultNvs,
    pub ble_enabled: bool,
}

impl Settings {
    pub fn load() -> Result<Self, EspError> {
        let partition = EspDefaultNvsPartition::take()?;
        let nvs = EspNvs::new(partition, NAMESPACE, true)?;
        let ble_enabled = nvs.get_u8(BLE_ENABLED_KEY)?.unwrap_or(1) != 0;

        Ok(Self { nvs, ble_enabled })
    }

    pub fn set_ble_enabled(&mut self, enabled: bool) -> Result<(), EspError> {
        self.nvs.set_u8(BLE_ENABLED_KEY, enabled as u8)?;
        self.ble_enabled = enabled;
        Ok(())
    }
}
