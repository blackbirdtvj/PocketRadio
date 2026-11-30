mod service;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use esp32_nimble::{
    enums::{AuthReq, SecurityIOCap},
    BLEAdvertisementData, BLEDevice,
};

use crate::state::{CmdSender, SharedState};
use service::RadioGatt;

const DEVICE_NAME: &str = "POCKETRADIO";
const ADV_MIN_INTERVAL: u16 = 1600;
const ADV_MAX_INTERVAL: u16 = 3200;
const CONN_MIN_INTERVAL: u16 = 80;
const CONN_MAX_INTERVAL: u16 = 160;
const CONN_LATENCY: u16 = 4;
const CONN_TIMEOUT: u16 = 600;

static RUNTIME: Mutex<Option<Runtime>> = Mutex::new(None);

struct Runtime {
    gatt: RadioGatt,
    stop_notifications: Arc<AtomicBool>,
    notification_thread: thread::JoinHandle<()>,
}

pub fn start(commands: CmdSender, state: SharedState) -> Result<(), String> {
    let mut runtime = RUNTIME.lock().map_err(|_| "BLE lifecycle lock poisoned")?;
    if runtime.is_some() {
        return Ok(());
    }

    let initial = state
        .lock()
        .map_err(|_| "radio state lock poisoned")?
        .clone();
    let device = BLEDevice::take();
    device
        .security()
        .set_auth(AuthReq::Bond | AuthReq::Sc)
        .set_io_cap(SecurityIOCap::NoInputNoOutput)
        .resolve_rpa();
    if let Err(err) = BLEDevice::set_device_name(DEVICE_NAME) {
        let _ = BLEDevice::deinit_full();
        return Err(format!("set BLE name: {err}"));
    }
    let server = device.get_server();
    server.on_authentication_complete(|_, _, result| match result {
        Ok(()) => log::info!("BLE authentication completed"),
        Err(err) => log::warn!("BLE authentication failed: {err}"),
    });
    server.on_connect(|server, desc| {
        log::info!("BLE client connected");
        if let Err(err) = server.update_conn_params(
            desc.conn_handle(),
            CONN_MIN_INTERVAL,
            CONN_MAX_INTERVAL,
            CONN_LATENCY,
            CONN_TIMEOUT,
        ) {
            log::warn!("failed to request connection parameters: {err}");
        }
    });
    server.on_disconnect(|_, reason| {
        log::info!("BLE client disconnected: {reason:?}");
    });
    let gatt = RadioGatt::create(server, &initial, commands, state.clone());

    let mut advertisement = BLEAdvertisementData::new();
    advertisement
        .name(DEVICE_NAME)
        .add_service_uuid(service::SERVICE_UUID);
    {
        let advertising = device.get_advertising();
        let mut advertising = advertising.lock();
        advertising
            .min_interval(ADV_MIN_INTERVAL)
            .max_interval(ADV_MAX_INTERVAL);
        if let Err(err) = advertising.set_data(&mut advertisement) {
            let _ = BLEDevice::deinit_full();
            return Err(format!("configure BLE advertising: {err}"));
        }
    }

    let stop_notifications = Arc::new(AtomicBool::new(false));
    let notification_thread = spawn_notifications(gatt.clone(), state, stop_notifications.clone())?;

    if let Err(err) = device.get_advertising().lock().start() {
        stop_notifications.store(true, Ordering::Release);
        let _ = notification_thread.join();
        drop(gatt);
        let _ = BLEDevice::deinit_full();
        return Err(format!("start BLE advertising: {err}"));
    }

    *runtime = Some(Runtime {
        gatt,
        stop_notifications,
        notification_thread,
    });
    log::info!("BLE advertising started");
    Ok(())
}

pub fn stop() -> Result<(), String> {
    let runtime = RUNTIME
        .lock()
        .map_err(|_| "BLE lifecycle lock poisoned")?
        .take();
    let Some(runtime) = runtime else {
        return Ok(());
    };

    runtime.stop_notifications.store(true, Ordering::Release);
    if runtime.notification_thread.join().is_err() {
        log::warn!("BLE notification thread panicked");
    }
    drop(runtime.gatt);

    let mut errors = Vec::new();
    let advertising = BLEDevice::take().get_advertising();
    {
        let advertising = advertising.lock();
        if advertising.is_advertising() {
            if let Err(err) = advertising.stop() {
                errors.push(format!("stop advertising: {err}"));
            }
        }
    }

    let server = BLEDevice::take().get_server();
    server.advertise_on_disconnect(false);
    let connections: Vec<u16> = server
        .connections()
        .map(|desc| desc.conn_handle())
        .collect();
    for handle in connections {
        if let Err(err) = server.disconnect(handle) {
            errors.push(format!("disconnect {handle}: {err}"));
        }
    }

    if let Err(err) = BLEDevice::deinit_full() {
        errors.push(format!("deinit BLE controller: {err}"));
    }

    if errors.is_empty() {
        log::info!("BLE controller deinitialized");
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn spawn_notifications(
    gatt: RadioGatt,
    state: SharedState,
    stop: Arc<AtomicBool>,
) -> Result<thread::JoinHandle<()>, String> {
    thread::Builder::new()
        .name("ble-notify".into())
        .stack_size(4096)
        .spawn(move || {
            let mut previous = match state.lock() {
                Ok(state) => state.clone(),
                Err(_) => {
                    log::error!("radio state lock poisoned; BLE notifications stopped");
                    return;
                }
            };

            while !stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(250));
                if stop.load(Ordering::Acquire) {
                    break;
                }

                let current = match state.lock() {
                    Ok(state) => state.clone(),
                    Err(_) => {
                        log::error!("radio state lock poisoned; BLE notifications stopped");
                        return;
                    }
                };
                if current != previous {
                    gatt.sync_changed(&previous, &current);
                    previous = current;
                }
            }
        })
        .map_err(|err| {
            let _ = BLEDevice::deinit_full();
            format!("spawn BLE notification thread: {err}")
        })
}
