use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub const FAST_CONN_MIN_INTERVAL: u16 = 12;
pub const FAST_CONN_MAX_INTERVAL: u16 = 24;
pub const RELAXED_CONN_MIN_INTERVAL: u16 = 80;
pub const RELAXED_CONN_MAX_INTERVAL: u16 = 120;
pub const CONN_LATENCY: u16 = 0;
pub const CONN_TIMEOUT: u16 = 400;
pub const CONNECTION_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionProfile {
    Fast,
    Relaxed,
}

impl ConnectionProfile {
    pub const fn params(self) -> (u16, u16, u16, u16) {
        match self {
            Self::Fast => (
                FAST_CONN_MIN_INTERVAL,
                FAST_CONN_MAX_INTERVAL,
                CONN_LATENCY,
                CONN_TIMEOUT,
            ),
            Self::Relaxed => (
                RELAXED_CONN_MIN_INTERVAL,
                RELAXED_CONN_MAX_INTERVAL,
                CONN_LATENCY,
                CONN_TIMEOUT,
            ),
        }
    }
}

#[derive(Clone, Copy)]
struct Connection {
    last_write: Instant,
    profile: ConnectionProfile,
}

#[derive(Default)]
pub struct ConnectionState {
    connections: BTreeMap<u16, Connection>,
    requests: BTreeMap<u16, ConnectionProfile>,
}

impl ConnectionState {
    pub fn connected(&mut self, handle: u16, now: Instant) {
        self.requests.remove(&handle);
        self.connections.insert(
            handle,
            Connection {
                last_write: now,
                profile: ConnectionProfile::Fast,
            },
        );
    }

    pub fn disconnected(&mut self, handle: u16) {
        self.connections.remove(&handle);
        self.requests.remove(&handle);
    }

    pub fn write(&mut self, handle: u16, now: Instant) {
        let Some(connection) = self.connections.get_mut(&handle) else {
            return;
        };
        connection.last_write = now;
        if connection.profile != ConnectionProfile::Fast {
            connection.profile = ConnectionProfile::Fast;
            self.requests.insert(handle, ConnectionProfile::Fast);
        }
    }

    pub fn queue_idle_updates(&mut self, now: Instant) {
        for (&handle, connection) in &mut self.connections {
            if connection.profile == ConnectionProfile::Fast
                && now.duration_since(connection.last_write) >= CONNECTION_IDLE_TIMEOUT
            {
                connection.profile = ConnectionProfile::Relaxed;
                self.requests.insert(handle, ConnectionProfile::Relaxed);
            }
        }
    }

    pub fn take_requests(&mut self) -> Vec<(u16, ConnectionProfile)> {
        std::mem::take(&mut self.requests).into_iter().collect()
    }

    pub fn timeout(&self, now: Instant) -> Option<Duration> {
        self.connections
            .values()
            .filter(|connection| connection.profile == ConnectionProfile::Fast)
            .map(|connection| {
                CONNECTION_IDLE_TIMEOUT.saturating_sub(now.duration_since(connection.last_write))
            })
            .min()
    }
}

#[cfg(target_os = "espidf")]
pub use imp::ConnectionEventRegistration;

#[cfg(target_os = "espidf")]
mod imp {
    use std::{ffi::c_void, ptr};

    use esp_idf_svc::sys::{
        ble_gap_conn_desc, ble_gap_conn_find, ble_gap_event, ble_gap_event_listener,
        ble_gap_event_listener_register, ble_gap_event_listener_unregister,
        BLE_GAP_EVENT_CONN_UPDATE,
    };

    pub struct ConnectionEventRegistration {
        listener: Box<ble_gap_event_listener>,
    }

    // The boxed listener has a stable address while owned by the BLE runtime.
    unsafe impl Send for ConnectionEventRegistration {}

    impl ConnectionEventRegistration {
        pub fn new() -> Result<Self, String> {
            let mut listener = Box::new(unsafe { std::mem::zeroed() });
            let result = unsafe {
                ble_gap_event_listener_register(&mut *listener, Some(log_update), ptr::null_mut())
            };
            if result != 0 {
                return Err(format!("register BLE connection event listener: {result}"));
            }
            Ok(Self { listener })
        }
    }

    impl Drop for ConnectionEventRegistration {
        fn drop(&mut self) {
            let result = unsafe { ble_gap_event_listener_unregister(&mut *self.listener) };
            if result != 0 {
                log::warn!("failed to unregister BLE connection event listener: {result}");
            }
        }
    }

    unsafe extern "C" fn log_update(event: *mut ble_gap_event, _arg: *mut c_void) -> i32 {
        let Some(event) = (unsafe { event.as_ref() }) else {
            return 0;
        };
        if u32::from(event.type_) != BLE_GAP_EVENT_CONN_UPDATE {
            return 0;
        }

        let update = unsafe { event.__bindgen_anon_1.conn_update };
        let mut desc = ble_gap_conn_desc::default();
        let result = unsafe { ble_gap_conn_find(update.conn_handle, &mut desc) };
        if update.status != 0 {
            log::warn!(
                "BLE connection {} parameter update rejected: status {}",
                update.conn_handle,
                update.status
            );
        }
        if result == 0 {
            log::info!(
                "BLE connection {} parameters: interval={}ms, latency={}, timeout={}ms",
                update.conn_handle,
                u32::from(desc.conn_itvl) * 5 / 4,
                desc.conn_latency,
                desc.supervision_timeout * 10
            );
        } else {
            log::warn!(
                "BLE connection {} parameters unavailable: {result}",
                update.conn_handle
            );
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_connection_relaxes_and_first_write_restores_fast_params() {
        let start = Instant::now();
        let mut state = ConnectionState::default();
        state.connected(7, start);
        assert_eq!(state.timeout(start), Some(CONNECTION_IDLE_TIMEOUT));

        state.queue_idle_updates(start + CONNECTION_IDLE_TIMEOUT - Duration::from_millis(1));
        assert!(state.take_requests().is_empty());

        state.queue_idle_updates(start + CONNECTION_IDLE_TIMEOUT);
        assert_eq!(state.take_requests(), vec![(7, ConnectionProfile::Relaxed)]);
        assert_eq!(state.timeout(start + CONNECTION_IDLE_TIMEOUT), None);
        assert!(state.take_requests().is_empty());

        state.write(
            7,
            start + CONNECTION_IDLE_TIMEOUT + Duration::from_millis(20),
        );
        assert_eq!(state.take_requests(), vec![(7, ConnectionProfile::Fast)]);
        state.write(
            7,
            start + CONNECTION_IDLE_TIMEOUT + Duration::from_millis(30),
        );
        assert!(state.take_requests().is_empty());
        assert_eq!(
            state.timeout(start + CONNECTION_IDLE_TIMEOUT + Duration::from_millis(30)),
            Some(CONNECTION_IDLE_TIMEOUT)
        );
    }

    #[test]
    fn pending_updates_keep_the_newest_profile_per_connection() {
        let start = Instant::now();
        let mut state = ConnectionState::default();
        state.connected(1, start);
        state.connected(2, start + Duration::from_secs(1));

        state.queue_idle_updates(start + CONNECTION_IDLE_TIMEOUT);
        assert_eq!(state.take_requests(), vec![(1, ConnectionProfile::Relaxed)]);
        state.queue_idle_updates(start + CONNECTION_IDLE_TIMEOUT + Duration::from_secs(1));
        state.write(1, start + CONNECTION_IDLE_TIMEOUT + Duration::from_secs(1));
        assert_eq!(
            state.take_requests(),
            vec![
                (1, ConnectionProfile::Fast),
                (2, ConnectionProfile::Relaxed)
            ]
        );

        state.disconnected(1);
        state.disconnected(2);
        assert_eq!(state.timeout(start), None);
        assert!(state.take_requests().is_empty());
    }

    #[test]
    fn parameter_profiles_keep_zero_latency_and_valid_timeout() {
        for profile in [ConnectionProfile::Fast, ConnectionProfile::Relaxed] {
            let (min, max, latency, timeout) = profile.params();
            assert!(min <= max);
            assert_eq!(latency, 0);
            assert!(u32::from(timeout) * 10 > 2 * u32::from(max) * 5 / 4);
        }
        assert_eq!(ConnectionProfile::Fast.params().0 * 5 / 4, 15);
        assert_eq!(ConnectionProfile::Fast.params().1 * 5 / 4, 30);
        assert_eq!(ConnectionProfile::Relaxed.params().0 * 5 / 4, 100);
        assert_eq!(ConnectionProfile::Relaxed.params().1 * 5 / 4, 150);
    }
}
