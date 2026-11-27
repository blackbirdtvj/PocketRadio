mod stub;

use std::{
    sync::{mpsc::Receiver, Arc, Mutex},
    thread,
    time::Duration,
};

use crate::{
    ble,
    settings::Settings,
    state::{Cmd, CmdSender, SharedState},
};
use stub::StubRadio;

pub fn spawn(
    command_sender: CmdSender,
    command_receiver: Receiver<Cmd>,
    state: SharedState,
    settings: Arc<Mutex<Settings>>,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("radio".into())
        .stack_size(6144)
        .spawn(move || run(command_sender, command_receiver, state, settings))
}

fn run(
    command_sender: CmdSender,
    command_receiver: Receiver<Cmd>,
    state: SharedState,
    settings: Arc<Mutex<Settings>>,
) {
    let mut radio = StubRadio::new(state.clone());

    loop {
        match command_receiver.recv_timeout(Duration::from_secs(2)) {
            Ok(Cmd::SetBle(enabled)) => set_ble(enabled, &settings, &command_sender, &state),
            Ok(cmd) => {
                log::info!("processing {cmd:?}");
                radio.apply(cmd);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => radio.simulate(),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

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
