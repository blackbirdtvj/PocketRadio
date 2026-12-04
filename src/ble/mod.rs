mod connection;
mod service;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use esp32_nimble::{
    enums::{AuthReq, SecurityIOCap},
    BLEAdvertisementData, BLEDevice, BLEServer,
};

use crate::state::{CmdSender, SharedState, SharedStateEvents};
use connection::{ConnectionEventRegistration, ConnectionProfile, ConnectionState};
use service::{RadioGatt, SharedStatusSubscriptions};

const DEVICE_NAME: &str = "POCKETRADIO";
const ADV_MIN_INTERVAL: u16 = 1600;
const ADV_MAX_INTERVAL: u16 = 3200;
const NOTIFY_INTERVAL: Duration = Duration::from_millis(50);

type SharedConnectionState = Arc<Mutex<ConnectionState>>;

static RUNTIME: Mutex<Option<Runtime>> = Mutex::new(None);

struct Runtime {
    gatt: RadioGatt,
    events: SharedStateEvents,
    stop_notifications: Arc<AtomicBool>,
    notification_thread: thread::JoinHandle<()>,
    connection_events: ConnectionEventRegistration,
}

pub fn start(
    commands: CmdSender,
    state: SharedState,
    events: SharedStateEvents,
) -> Result<(), String> {
    let mut runtime = RUNTIME.lock().map_err(|_| "BLE lifecycle lock poisoned")?;
    if runtime.is_some() {
        return Ok(());
    }

    let initial = state
        .lock()
        .map_err(|_| "radio state lock poisoned")?
        .clone();
    BLEDevice::init();
    let device = BLEDevice::take();
    log_sleep_clock();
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
    let connection_events = match ConnectionEventRegistration::new() {
        Ok(registration) => registration,
        Err(err) => {
            let _ = BLEDevice::deinit_full();
            return Err(err);
        }
    };
    let status_subscriptions = SharedStatusSubscriptions::default();
    let connections = SharedConnectionState::default();
    let connect_connections = connections.clone();
    let connect_events = events.clone();
    server.on_connect(move |server, desc| {
        log::info!("BLE client connected");
        let handle = desc.conn_handle();
        connect_connections
            .lock()
            .unwrap()
            .connected(handle, Instant::now());
        request_connection_params(server, handle, ConnectionProfile::Fast);
        connect_events.notify();
    });
    let disconnect_commands = commands.clone();
    let disconnect_subscriptions = status_subscriptions.clone();
    let disconnect_connections = connections.clone();
    let disconnect_events = events.clone();
    server.on_disconnect(move |desc, reason| {
        log::info!("BLE client disconnected: {reason:?}");
        disconnect_subscriptions.update(desc.conn_handle(), false, &disconnect_commands);
        disconnect_connections
            .lock()
            .unwrap()
            .disconnected(desc.conn_handle());
        disconnect_events.notify();
    });
    let gatt = RadioGatt::create(
        server,
        &initial,
        commands,
        state.clone(),
        events.clone(),
        connections.clone(),
        status_subscriptions,
    );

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
            drop(connection_events);
            let _ = BLEDevice::deinit_full();
            return Err(format!("configure BLE advertising: {err}"));
        }
    }

    let stop_notifications = Arc::new(AtomicBool::new(false));
    let notification_thread = match spawn_notifications(
        gatt.clone(),
        state,
        events.clone(),
        connections,
        stop_notifications.clone(),
    ) {
        Ok(thread) => thread,
        Err(err) => {
            drop(connection_events);
            let _ = BLEDevice::deinit_full();
            return Err(err);
        }
    };

    if let Err(err) = device.get_advertising().lock().start() {
        stop_notifications.store(true, Ordering::Release);
        events.notify();
        let _ = notification_thread.join();
        drop(gatt);
        drop(connection_events);
        let _ = BLEDevice::deinit_full();
        return Err(format!("start BLE advertising: {err}"));
    }

    *runtime = Some(Runtime {
        gatt,
        events,
        stop_notifications,
        notification_thread,
        connection_events,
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
    runtime.events.notify();
    if runtime.notification_thread.join().is_err() {
        log::warn!("BLE notification thread panicked");
    }
    drop(runtime.gatt);
    drop(runtime.connection_events);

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
    events: SharedStateEvents,
    connections: SharedConnectionState,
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
            let mut observed = events.generation();
            let mut next_notify = Instant::now();

            while !stop.load(Ordering::Acquire) {
                let current = match state.lock() {
                    Ok(state) => state.clone(),
                    Err(_) => {
                        log::error!("radio state lock poisoned; BLE notifications stopped");
                        return;
                    }
                };
                let now = Instant::now();
                let mut timeout =
                    (current != previous).then(|| next_notify.saturating_duration_since(now));
                if let Some(connection_timeout) = connections.lock().unwrap().timeout(now) {
                    timeout = Some(timeout.map_or(connection_timeout, |timeout| {
                        timeout.min(connection_timeout)
                    }));
                }
                events.wait(&mut observed, timeout);
                if stop.load(Ordering::Acquire) {
                    break;
                }

                let now = Instant::now();
                let requests = {
                    let mut connections = connections.lock().unwrap();
                    connections.queue_idle_updates(now);
                    connections.take_requests()
                };
                for (handle, profile) in requests {
                    request_connection_params(BLEDevice::take().get_server(), handle, profile);
                }

                let current = match state.lock() {
                    Ok(state) => state.clone(),
                    Err(_) => {
                        log::error!("radio state lock poisoned; BLE notifications stopped");
                        return;
                    }
                };
                if current != previous && now >= next_notify {
                    gatt.sync_changed(&previous, &current);
                    previous = current;
                    next_notify = now + NOTIFY_INTERVAL;
                }
            }
        })
        .map_err(|err| format!("spawn BLE notification thread: {err}"))
}

fn request_connection_params(server: &mut BLEServer, handle: u16, profile: ConnectionProfile) {
    let (min_interval, max_interval, latency, timeout) = profile.params();
    if let Err(err) =
        server.update_conn_params(handle, min_interval, max_interval, latency, timeout)
    {
        log::warn!("failed to request {profile:?} connection parameters: {err}");
    }
}

fn log_sleep_clock() {
    use esp_idf_svc::sys::{
        esp_bt_get_lpclk_src, esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_EXT_32K_XTAL,
        esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_MAIN_XTAL,
        esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_NONE,
        esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_RTC_SLOW,
    };

    let clock = unsafe { esp_bt_get_lpclk_src() };
    if clock == esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_MAIN_XTAL {
        log::info!("BLE sleep clock: main XTAL");
    } else if clock == esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_EXT_32K_XTAL {
        log::info!("BLE sleep clock: external 32.768 kHz crystal");
    } else if clock == esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_RTC_SLOW {
        log::warn!("BLE sleep clock: internal 136 kHz RC; BLE connections may be unreliable");
    } else if clock == esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_NONE {
        log::warn!("BLE sleep clock is not configured");
    } else {
        log::warn!("BLE sleep clock: unknown source {clock}");
    }

    #[cfg(esp_idf_bt_ctrl_lpclk_sel_ext_32k_xtal)]
    if clock != esp_bt_sleep_clock_t_ESP_BT_SLEEP_CLOCK_EXT_32K_XTAL {
        log::warn!(
            "external 32.768 kHz crystal selected but not detected; BLE fell back to the main XTAL"
        );
    }
}
