mod ble;
mod display;
mod encoder;
mod menu;
mod pinout;
mod power;
mod radio;
mod settings;
mod state;

use std::sync::{
    atomic::{AtomicBool, AtomicPtr, Ordering},
    mpsc, Arc, Mutex,
};

use esp_idf_svc::{
    hal::{
        gpio::{AnyIOPin, InterruptType, Level, PinDriver, Pull},
        peripherals::Peripherals,
    },
    sys::{
        gpio_get_level, tskTaskControlBlock, ulTaskGenericNotifyTake,
        vTaskGenericNotifyGiveFromISR, xTaskGetCurrentTaskHandle,
    },
};
use pinout::{
    AUDIO_SEL_HEADPHONE_ACTIVE_LEVEL, ENCODER_PINA, ENCODER_PINB, HEADPHONE_DETECT,
    HEADPHONE_DETECT_ACTIVE_LEVEL, MW_SW, MW_SW_ACTIVE_LEVEL, SW2,
};
use settings::Settings;
use state::{Cmd, RadioState, StateEvents};

static HEADPHONE_DETECTED: AtomicBool = AtomicBool::new(false);
static MW_SW_PRESSED: AtomicBool = AtomicBool::new(false);
static BOOT_BUTTON_PRESSED: AtomicBool = AtomicBool::new(false);
static MAIN_TASK: AtomicPtr<tskTaskControlBlock> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn wake_main() {
    let task = MAIN_TASK.load(Ordering::Relaxed);
    if !task.is_null() {
        let mut higher_priority_task_woken = 0;
        unsafe {
            vTaskGenericNotifyGiveFromISR(task, 0, &mut higher_priority_task_woken);
        }
    }
}

fn update_input(pin: u8, active_level: u8, state: &AtomicBool) {
    let level = unsafe { gpio_get_level(pin as _) } as u8;
    state.store(level == active_level, Ordering::Relaxed);

    // GPIO wakeup is level-triggered; arm the opposite level to catch the next edge.
    if let Err(err) = power::enable_gpio_wakeup(pin, level == 0) {
        log::warn!("failed to arm GPIO{pin} wakeup: {err}");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    power::configure()?;
    MAIN_TASK.store(unsafe { xTaskGetCurrentTaskHandle() }, Ordering::Relaxed);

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
            wake_main();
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
            wake_main();
        })?;
    }
    update_input(MW_SW, MW_SW_ACTIVE_LEVEL, &MW_SW_PRESSED);
    mw_sw.enable_interrupt()?;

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
    let state_events = Arc::new(StateEvents::default());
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
        state_events.clone(),
        settings.clone(),
        headphones,
    )?;

    if settings.lock().unwrap().ble_enabled {
        if let Err(err) = ble::start(command_sender.clone(), state, state_events) {
            log::error!("failed to start BLE: {err}");
        }
    }

    // TEMP: toggle BLE with the BOOT button until the menu is implemented.
    let mut boot_button = PinDriver::input(peripherals.pins.gpio9, Pull::Floating)?;
    boot_button.set_interrupt_type(InterruptType::AnyEdge)?;
    unsafe {
        boot_button.subscribe(|| {
            update_input(SW2, 0, &BOOT_BUTTON_PRESSED);
            wake_main();
        })?;
    }
    update_input(SW2, 0, &BOOT_BUTTON_PRESSED);
    boot_button.enable_interrupt()?;
    let mut button_was_pressed = BOOT_BUTTON_PRESSED.load(Ordering::Relaxed);

    if !cfg!(debug_assertions) {
        log::set_max_level(log::LevelFilter::Warn);
    }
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

        let button_pressed = BOOT_BUTTON_PRESSED.load(Ordering::Relaxed);
        if button_pressed && !button_was_pressed {
            let enabled = !settings.lock().unwrap().ble_enabled;
            if let Err(err) = command_sender.send(Cmd::SetBle(enabled)) {
                log::error!("failed to queue BLE toggle: {err}");
                break;
            }
        }
        button_was_pressed = button_pressed;
        unsafe {
            ulTaskGenericNotifyTake(0, 1, u32::MAX);
        }
    }

    Ok(())
}
