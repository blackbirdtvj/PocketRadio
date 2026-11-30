mod ble;
mod display;
mod encoder;
mod menu;
mod pinout;
mod radio;
mod settings;
mod state;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

use esp_idf_svc::{
    hal::{
        gpio::{AnyIOPin, InterruptType, Level, PinDriver, Pull},
        peripherals::Peripherals,
    },
    sys::{
        esp, esp_sleep_enable_gpio_wakeup, gpio_get_level, gpio_int_type_t_GPIO_INTR_HIGH_LEVEL,
        gpio_int_type_t_GPIO_INTR_LOW_LEVEL, gpio_wakeup_enable,
    },
};
use pinout::{
    AUDIO_SEL_HEADPHONE_ACTIVE_LEVEL, ENCODER_PINA, ENCODER_PINB, HEADPHONE_DETECT,
    HEADPHONE_DETECT_ACTIVE_LEVEL, MW_SW, MW_SW_ACTIVE_LEVEL,
};
use settings::Settings;

static HEADPHONE_DETECTED: AtomicBool = AtomicBool::new(false);
static MW_SW_PRESSED: AtomicBool = AtomicBool::new(false);

fn update_input(pin: u8, active_level: u8, state: &AtomicBool) {
    let level = unsafe { gpio_get_level(pin as _) } as u8;
    state.store(level == active_level, Ordering::Relaxed);

    // GPIO wakeup is level-triggered; arm the opposite level to catch the next edge.
    unsafe {
        gpio_wakeup_enable(
            pin as _,
            if level == 0 {
                gpio_int_type_t_GPIO_INTR_HIGH_LEVEL
            } else {
                gpio_int_type_t_GPIO_INTR_LOW_LEVEL
            },
        );
    }
}
use state::{Cmd, RadioState};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let settings = Settings::load()?;

    let peripherals = Peripherals::take()?;

    let mut headphone_detect = PinDriver::input(peripherals.pins.gpio0, Pull::Up)?;
    headphone_detect.set_interrupt_type(InterruptType::AnyEdge)?;
    unsafe {
        headphone_detect.subscribe(|| {
            update_input(
                HEADPHONE_DETECT,
                HEADPHONE_DETECT_ACTIVE_LEVEL,
                &HEADPHONE_DETECTED,
            );
        })?;
    }
    update_input(
        HEADPHONE_DETECT,
        HEADPHONE_DETECT_ACTIVE_LEVEL,
        &HEADPHONE_DETECTED,
    );
    headphone_detect.enable_interrupt()?;

    let mut mw_sw = PinDriver::input(peripherals.pins.gpio4, Pull::Up)?;
    mw_sw.set_interrupt_type(InterruptType::AnyEdge)?;
    unsafe {
        mw_sw.subscribe(|| {
            update_input(MW_SW, MW_SW_ACTIVE_LEVEL, &MW_SW_PRESSED);
        })?;
    }
    update_input(MW_SW, MW_SW_ACTIVE_LEVEL, &MW_SW_PRESSED);
    mw_sw.enable_interrupt()?;
    esp!(unsafe { esp_sleep_enable_gpio_wakeup() })?;

    let mut headphones = HEADPHONE_DETECTED.load(Ordering::Relaxed);
    let mut audio_sel = PinDriver::output(peripherals.pins.gpio8)?;
    audio_sel.set_level(if headphones == (AUDIO_SEL_HEADPHONE_ACTIVE_LEVEL != 0) {
        Level::High
    } else {
        Level::Low
    })?;

    let volume = settings.volume(headphones);
    let mut initial_state = RadioState {
        volume,
        ..RadioState::default()
    };
    initial_state.restore(settings.last_band, settings.band_memory);
    let state = Arc::new(Mutex::new(initial_state));
    let settings = Arc::new(Mutex::new(settings));
    let (command_sender, command_receiver) = mpsc::channel();
    // The typed GPIO20/21 peripherals remain unused; pinout selects the encoder pins.
    let encoder_a = unsafe { AnyIOPin::steal(ENCODER_PINA) };
    let encoder_b = unsafe { AnyIOPin::steal(ENCODER_PINB) };
    let mut encoder = encoder::Encoder::new(
        encoder_a,
        encoder_b,
        true,
        true,
        encoder::VolumeControl::new(command_sender.clone()),
    )?;
    radio::spawn(
        command_sender.clone(),
        command_receiver,
        state.clone(),
        settings.clone(),
        headphones,
    )?;

    if settings.lock().unwrap().ble_enabled {
        if let Err(err) = ble::start(command_sender.clone(), state) {
            log::error!("failed to start BLE: {err}");
        }
    }

    // TEMP: toggle BLE with the BOOT button until the menu is implemented.
    let boot_button = PinDriver::input(peripherals.pins.gpio9, Pull::Floating)?;
    let mut button_was_pressed = boot_button.is_low();
    loop {
        if let Err(err) = encoder.poll() {
            log::error!("failed to queue encoder change: {err}");
            break;
        }

        let detected = HEADPHONE_DETECTED.load(Ordering::Relaxed);
        if detected != headphones {
            headphones = detected;
            audio_sel.set_level(if headphones == (AUDIO_SEL_HEADPHONE_ACTIVE_LEVEL != 0) {
                Level::High
            } else {
                Level::Low
            })?;
            if let Err(err) = command_sender.send(Cmd::SetHeadphonesDetected(headphones)) {
                log::error!("failed to queue headphone output change: {err}");
                break;
            }
        }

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
