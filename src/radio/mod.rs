mod stub;

use std::{
    sync::{mpsc::Receiver, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use crate::{
    ble,
    settings::Settings,
    state::{BandMemory, Cmd, CmdSender, SharedState, BAND_COUNT, VOLUME_MAX},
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

const SAVE_DEBOUNCE: Duration = Duration::from_secs(10);
const STATUS_INTERVAL: Duration = Duration::from_secs(1);
const SEEK_INTERVAL: Duration = Duration::from_millis(100);

struct PendingSave {
    headphones: bool,
    volume: u8,
    band: u8,
    band_memory: [Option<BandMemory>; BAND_COUNT],
    changed_at: Instant,
}

fn run(
    command_sender: CmdSender,
    command_receiver: Receiver<Cmd>,
    state: SharedState,
    settings: Arc<Mutex<Settings>>,
    mut headphones: bool,
) {
    let mut radio = StubRadio::new(state.clone());
    let mut pending_save: Option<PendingSave> = None;

    loop {
        flush_due_save(&settings, &mut pending_save);
        let seeking = state.lock().unwrap().seek != 0;
        let mut timeout = if seeking {
            SEEK_INTERVAL
        } else {
            STATUS_INTERVAL
        };
        if let Some(pending) = pending_save.as_ref() {
            timeout = timeout.min(SAVE_DEBOUNCE.saturating_sub(pending.changed_at.elapsed()));
        }

        match command_receiver.recv_timeout(timeout) {
            Ok(Cmd::SetBle(enabled)) => set_ble(enabled, &settings, &command_sender, &state),
            Ok(Cmd::SetVolume(volume)) => {
                log::info!("processing volume change to {volume}");
                radio.apply(Cmd::SetVolume(volume));
                send_volume_i2c(volume);
                queue_save(&state, headphones, &mut pending_save);
            }
            Ok(Cmd::AdjustVolume(delta)) => {
                let current = state.lock().unwrap().volume;
                let volume = (i32::from(current) + delta).clamp(0, i32::from(VOLUME_MAX)) as u8;
                if volume != current {
                    log::info!("processing volume change to {volume}");
                    radio.apply(Cmd::SetVolume(volume));
                    send_volume_i2c(volume);
                    queue_save(&state, headphones, &mut pending_save);
                }
            }
            Ok(Cmd::SetHeadphonesDetected(detected)) => {
                headphones = detected;
                let volume = settings.lock().unwrap().volume(headphones);
                radio.apply(Cmd::SetVolume(volume));
                send_volume_i2c(volume);
            }
            Ok(cmd @ (Cmd::SetFreq(_) | Cmd::SetBand(_) | Cmd::SetMode(_) | Cmd::SetStep(_))) => {
                log::info!("processing {cmd:?}");
                radio.apply(cmd);
                queue_save(&state, headphones, &mut pending_save);
            }
            Ok(Cmd::SetSeek(direction)) => {
                radio.apply(Cmd::SetSeek(direction));
                if direction == 0 {
                    queue_save(&state, headphones, &mut pending_save);
                }
            }
            Ok(cmd) => {
                log::info!("processing {cmd:?}");
                radio.apply(cmd);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if seeking {
                    radio.seek_step();
                    if state.lock().unwrap().seek == 0 {
                        queue_save(&state, headphones, &mut pending_save);
                    }
                } else {
                    radio.simulate();
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                flush_save(&settings, &mut pending_save);
                break;
            }
        }
    }
}

fn queue_save(state: &SharedState, headphones: bool, pending: &mut Option<PendingSave>) {
    let state = state.lock().unwrap();
    *pending = Some(PendingSave {
        headphones,
        volume: state.volume,
        band: state.band,
        band_memory: state.band_memory,
        changed_at: Instant::now(),
    });
}

fn flush_due_save(settings: &Arc<Mutex<Settings>>, pending: &mut Option<PendingSave>) {
    if pending
        .as_ref()
        .is_some_and(|pending| pending.changed_at.elapsed() >= SAVE_DEBOUNCE)
    {
        flush_save(settings, pending);
    }
}

fn flush_save(settings: &Arc<Mutex<Settings>>, pending: &mut Option<PendingSave>) {
    let Some(pending) = pending.take() else {
        return;
    };
    let mut settings = settings.lock().unwrap();
    if let Err(err) = settings.set_volume(pending.headphones, pending.volume) {
        log::error!("failed to persist volume: {err}");
    }
    if let Err(err) = settings.set_band_state(pending.band, &pending.band_memory) {
        log::error!("failed to persist band state: {err}");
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
