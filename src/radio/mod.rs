mod stub;

use std::{
    sync::{mpsc::Receiver, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use crate::{
    ble,
    settings::Settings,
    state::{Cmd, CmdSender, SharedState, VOLUME_MAX},
};
use stub::StubRadio;

pub fn spawn(
    command_sender: CmdSender,
    command_receiver: Receiver<Cmd>,
    state: SharedState,
    settings: Arc<Mutex<Settings>>,
    headphones: bool,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("radio".into())
        .stack_size(6144)
        .spawn(move || {
            run(
                command_sender,
                command_receiver,
                state,
                settings,
                headphones,
            )
        })
}

const VOLUME_SAVE_DEBOUNCE: Duration = Duration::from_secs(10);

type PendingVolume = (bool, u8, Instant);

fn run(
    command_sender: CmdSender,
    command_receiver: Receiver<Cmd>,
    state: SharedState,
    settings: Arc<Mutex<Settings>>,
    mut headphones: bool,
) {
    let mut radio = StubRadio::new(state.clone());
    let mut pending_volume: Option<PendingVolume> = None;

    loop {
        if pending_volume
            .as_ref()
            .is_some_and(|(_, _, changed_at)| changed_at.elapsed() >= VOLUME_SAVE_DEBOUNCE)
        {
            flush_volume(&settings, &mut pending_volume);
        }

        let timeout = pending_volume.as_ref().map_or(Duration::from_secs(2), {
            |(_, _, changed_at)| VOLUME_SAVE_DEBOUNCE.saturating_sub(changed_at.elapsed())
        });
        match command_receiver.recv_timeout(timeout) {
            Ok(Cmd::SetBle(enabled)) => set_ble(enabled, &settings, &command_sender, &state),
            Ok(Cmd::SetVolume(volume)) => {
                log::info!("processing volume change to {volume}");
                radio.apply(Cmd::SetVolume(volume));
                send_volume_i2c(volume);
                pending_volume = Some((headphones, volume, Instant::now()));
            }
            Ok(Cmd::AdjustVolume(delta)) => {
                let current = state.lock().unwrap().volume;
                let volume = (i32::from(current) + delta).clamp(0, i32::from(VOLUME_MAX)) as u8;
                if volume != current {
                    log::info!("processing volume change to {volume}");
                    radio.apply(Cmd::SetVolume(volume));
                    send_volume_i2c(volume);
                    pending_volume = Some((headphones, volume, Instant::now()));
                }
            }
            Ok(Cmd::SetHeadphonesDetected(detected)) => {
                headphones = detected;
                let volume = settings.lock().unwrap().volume(headphones);
                radio.apply(Cmd::SetVolume(volume));
                send_volume_i2c(volume);
            }
            Ok(cmd) => {
                log::info!("processing {cmd:?}");
                radio.apply(cmd);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if pending_volume.is_some() {
                    flush_volume(&settings, &mut pending_volume);
                } else {
                    radio.simulate();
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                flush_volume(&settings, &mut pending_volume);
                break;
            }
        }
    }
}

fn flush_volume(settings: &Arc<Mutex<Settings>>, pending: &mut Option<PendingVolume>) {
    if let Some((headphones, volume, _)) = pending.take() {
        if let Err(err) = settings.lock().unwrap().set_volume(headphones, volume) {
            log::error!("failed to persist volume: {err}");
        }
    }
}

fn send_volume_i2c(_volume: u8) {}

fn set_ble(
    enabled: bool,
    settings: &Arc<Mutex<Settings>>,
    commands: &CmdSender,
    state: &SharedState,
) {
    if let Err(err) = settings.lock().unwrap().set_ble_enabled(enabled) {
        log::error!("failed to persist BLE setting: {err}");
        return;
    }

    let result = if enabled {
        ble::start(commands.clone(), state.clone())
    } else {
        ble::stop()
    };

    if let Err(err) = result {
        log::error!("BLE lifecycle error: {err}");
    }
}
