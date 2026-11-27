mod ble;
mod display;
mod menu;
mod radio;
mod settings;
mod state;

use std::{
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

use esp_idf_svc::hal::{
    gpio::{PinDriver, Pull},
    peripherals::Peripherals,
};
use settings::Settings;
use state::{Cmd, RadioState};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let (command_sender, command_receiver) = mpsc::channel();
    let state = Arc::new(Mutex::new(RadioState::default()));
    let settings = Arc::new(Mutex::new(Settings::load()?));
    radio::spawn(
        command_sender.clone(),
        command_receiver,
        state.clone(),
        settings.clone(),
    )?;

    if settings.lock().unwrap().ble_enabled {
        if let Err(err) = ble::start(command_sender.clone(), state) {
            log::error!("failed to start BLE: {err}");
        }
    }

    // TEMP: toggle BLE with the BOOT button until the menu is implemented.
    let peripherals = Peripherals::take()?;
    let boot_button = PinDriver::input(peripherals.pins.gpio9, Pull::Floating)?;
    let mut button_was_pressed = boot_button.is_low();
    loop {
        let button_pressed = boot_button.is_low();
        if button_pressed && !button_was_pressed {
            let enabled = !settings.lock().unwrap().ble_enabled;
            if let Err(err) = command_sender.send(Cmd::SetBle(enabled)) {
                log::error!("failed to queue BLE toggle: {err}");
                break;
            }
        }
        button_was_pressed = button_pressed;
        std::thread::sleep(Duration::from_millis(50));
    }

    Ok(())
}
