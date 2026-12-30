use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use tokio::sync::{Mutex, MutexGuard};
use tracing::info;
use wbeamd_api::{ActiveConfig, ConfigPatch};
use wbeamd_core::domain::device_name::device_of;
use wbeamd_core::{CoreError, DaemonCore, LaunchRequest};
#[cfg(windows)]
use wbeamd_core::infra::{adb, windows_profile::WindowsProfile};

#[derive(Clone)]
pub(crate) struct SessionCore {
    pub(crate) core: Arc<DaemonCore>,
    pub(crate) stream_port: u16,
}

#[derive(Debug, Deserialize, Default, Clone)]
pub(crate) struct SessionQuery {
    pub(crate) serial: Option<String>,
    pub(crate) stream_port: Option<u16>,
    /// Optional precondition for cleanup after a failed Windows panel launch.
    #[cfg(windows)]
    pub(crate) run_id: Option<u64>,
    pub(crate) display_mode: Option<String>,
    pub(crate) capture_backend: Option<String>,
    /// The screen to mirror, a `connector` of the host probe's `monitors`.
    pub(crate) monitor: Option<String>,
}

/// Both session maps are held under a single lock to avoid the double-lock
/// acquisition that the previous design (two separate Mutexes) required when
/// inserting into both maps atomically in `resolve_core`.
struct SessionMaps {
    by_serial: HashMap<String, SessionCore>,
    by_port: HashMap<u16, SessionCore>,
}

pub(crate) struct SessionRegistry {
    pub(crate) root: PathBuf,
    pub(crate) control_port: u16,
    pub(crate) base_stream_port: u16,
    pub(crate) default_core: Arc<DaemonCore>,
    pub(crate) portal_start_gate: Mutex<()>,
    pub(crate) portal_output_by_serial: Mutex<HashMap<String, String>>,
    /// Combined lock for serial→core and port→core maps.  Single acquisition
    /// per `resolve_core` call; no ordering hazards.
    sessions: Mutex<SessionMaps>,
}

impl SessionRegistry {
    fn single_serial_core(guard: &SessionMaps) -> Option<Arc<DaemonCore>> {
        (guard.by_serial.len() == 1)
            .then(|| guard.by_serial.iter().next().map(|(_, s)| s.core.clone()))
            .flatten()
    }

    fn should_reuse_serial_binding(
        requested_stream_port: Option<u16>,
        existing_stream_port: u16,
        legacy_android_port: u16,
    ) -> bool {
        requested_stream_port
            .map(|p| p == existing_stream_port || p == legacy_android_port)
            .unwrap_or(true)
    }

    fn normalize_requested_port(&self, requested_stream_port: Option<u16>) -> Option<u16> {
        #[cfg(windows)]
        if WindowsProfile::current() == WindowsProfile::Preview {
            // 15000 identifies the socket on Android, never a host listener.
            return requested_stream_port.filter(|&port| port != WindowsProfile::Preview.android_stream_port());
        }
        requested_stream_port.filter(|p| *p > 0).map(|port| {
            if port == self.control_port {
                port.saturating_add(1)
            } else {
                port
            }
        })
    }

    fn serial_key(serial: Option<&str>) -> Option<&str> {
        serial.map(str::trim).filter(|s| !s.is_empty())
    }

    fn allow_single_device_fallback(port: Option<u16>) -> bool {
        // After one of two clients stops, late reports for its explicit port
        // must never be attached to the sole remaining Windows session.
        #[cfg(windows)]
        if WindowsProfile::current() == WindowsProfile::Preview {
            return port.is_none();
        }
        let _ = port;
        true
    }

    pub(crate) fn new(
        root: PathBuf,
        base_stream_port: u16,
        control_port: u16,
        default_core: Arc<DaemonCore>,
    ) -> Self {
        Self {
            root,
            control_port,
            base_stream_port,
            default_core,
            portal_start_gate: Mutex::new(()),
            portal_output_by_serial: Mutex::new(HashMap::new()),
            sessions: Mutex::new(SessionMaps {
                by_serial: HashMap::new(),
                by_port: HashMap::new(),
            }),
        }
    }

    /// The session maps, without the sessions that closed since the last look.
    async fn maps(&self) -> MutexGuard<'_, SessionMaps> {
        let mut guard = self.sessions.lock().await;
        let gone: Vec<String> = guard
            .by_serial
            .iter()
            .filter(|(_, entry)| entry.core.is_closed())
            .map(|(serial, _)| serial.clone())
            .collect();
        guard.by_serial.retain(|_, entry| !entry.core.is_closed());
        guard.by_port.retain(|_, entry| !entry.core.is_closed());
        if !gone.is_empty() {
            let mut outputs = self.portal_output_by_serial.lock().await;
            for serial in gone {
                outputs.remove(&serial);
            }
        }
        guard
    }

    /// Session for a /start: creates one, or moves the serial to the
    /// requested port. Everything else must use `find_session`.
    pub(crate) async fn resolve_core(
        &self,
        serial: Option<&str>,
        requested_stream_port: Option<u16>,
    ) -> Result<Arc<DaemonCore>, CoreError> {
        let legacy_android_port = self.base_stream_port.saturating_add(2);
        let requested_stream_port = self.normalize_requested_port(requested_stream_port);

        if let Some(normalized) = Self::serial_key(serial) {
            #[cfg(windows)]
            let requested_stream_port = if WindowsProfile::current() == WindowsProfile::Preview {
                // The APK may still carry a host port from before a restart.
                // A stale hint must not move this or any other device's stream.
                None
            } else {
                requested_stream_port
            };
            return self
                .resolve_core_with_serial(normalized, requested_stream_port, legacy_android_port)
                .await;
        }

        #[cfg(windows)]
        if requested_stream_port.is_some_and(|port| {
            port != self.base_stream_port && !WindowsProfile::current().accepts_session_port(port)
        }) {
            return Err(CoreError::NoDevice);
        }
        Ok(self.resolve_core_without_serial(requested_stream_port).await)
    }

    async fn resolve_core_with_serial(
        &self,
        normalized: &str,
        requested_stream_port: Option<u16>,
        legacy_android_port: u16,
    ) -> Result<Arc<DaemonCore>, CoreError> {
        let mismatched = {
            let guard = self.maps().await;
            self.find_serial_mismatch(
                &guard,
                normalized,
                requested_stream_port,
                legacy_android_port,
            )
        };

        let mut previous_launch = None;
        if let Some(existing) = mismatched {
            previous_launch = Some(
                self.release_mismatched_serial_core(normalized, requested_stream_port, existing)
                    .await,
            );
        }

        let mut port_in_use = false;
        loop {
            // A session in the way: the device's own under an earlier name or
            // from a start that ran alongside, or another device's on the
            // requested port.
            let (in_the_way, renamed) = {
                let mut guard = self.maps().await;
                let requested = requested_stream_port.filter(|_| !port_in_use);
                // Also the one that another start of this device just made.
                if let Some(core) = Self::reuse_serial_core_from_guard(
                    &guard,
                    normalized,
                    requested,
                    legacy_android_port,
                ) {
                    return Ok(core);
                }
                // Preview must keep an in-flight USB session on USB (and a
                // Wi-Fi session on its own TLS instance). An explicit Stop
                // frees the device for a different transport.
                #[cfg(windows)]
                if WindowsProfile::current() == WindowsProfile::Preview {
                    if let Some((_, entry)) = guard.by_serial.iter().find(|(name, _)| {
                        device_of(name) == device_of(normalized)
                            && !adb::same_transport(name, normalized)
                    }) {
                        // A child can fail asynchronously after Start returned.
                        // Preserve that diagnostic until a transport switch.
                        let previous = entry.core.clone();
                        drop(guard);
                        if !previous.status().await.base.last_error.is_empty() {
                            previous.discard_failed_preview_start().await;
                        }
                        if previous.is_closed() {
                            continue;
                        }
                        return Err(CoreError::UnsupportedHost(
                            "Stop the existing Preview session before switching this device to a different ADB connection.".into(),
                        ));
                    }
                }
                if let Some(entry) = Self::session_of_device(&guard, normalized) {
                    (entry.clone(), true)
                } else {
                    match requested.and_then(|port| guard.by_port.get(&port).cloned()) {
                        Some(entry)
                            if cfg!(windows) || Self::serves_another_device(&guard, &entry.core, normalized) =>
                        {
                            (entry, false)
                        }
                        Some(entry) => return Ok(Self::bind_serial(&mut guard, normalized, entry)),
                        None => {
                            let candidate = requested.filter(|&port| self.port_is_available(&guard, port));
                            #[cfg(windows)]
                            let candidate = candidate.or_else(|| {
                                adb::windows_recover_port(normalized)
                                    .filter(|port| !guard.by_port.contains_key(port))
                            });
                            let stream_port = candidate
                                .or_else(|| self.free_port(&guard))
                                .ok_or_else(|| CoreError::Io("No available WayBeam stream port".to_string()))?;
                            let core =
                                self.create_serial_core(&mut guard, normalized, stream_port);
                            drop(guard);
                            if let Some(launch) = previous_launch {
                                core.adopt_launch_request(launch).await;
                            }
                            return Ok(core);
                        }
                    }
                }
            };
            let other = in_the_way.core.clone();
            if renamed {
                // One device never gets two streams.
                previous_launch = Some(
                    self.release_mismatched_serial_core(
                        normalized,
                        requested_stream_port,
                        in_the_way,
                    )
                    .await,
                );
            } else if other.is_live().await {
                info!(
                    serial = normalized,
                    requested_stream_port = requested_stream_port.unwrap_or_default(),
                    "another device streams on the requested port; taking a free one"
                );
                port_in_use = true;
            } else {
                #[cfg(not(windows))]
                self.forget_core(&other).await;
                let _ = other.close().await;
                #[cfg(windows)]
                self.forget_core(&other).await;
            }
        }
    }

    async fn resolve_core_without_serial(
        &self,
        requested_stream_port: Option<u16>,
    ) -> Arc<DaemonCore> {
        if Self::allow_single_device_fallback(requested_stream_port) {
            let guard = self.maps().await;
            if let Some(core) = Self::single_serial_core(&guard) {
                return core;
            }
        }

        let Some(stream_port) = requested_stream_port else {
            return self.default_core.clone();
        };
        if stream_port == self.base_stream_port {
            return self.default_core.clone();
        }

        let mut guard = self.maps().await;
        if let Some(existing) = guard.by_port.get(&stream_port) {
            return existing.core.clone();
        }

        let core = Arc::new(DaemonCore::new_for_session(
            self.root.clone(),
            stream_port,
            self.control_port,
            Some(format!("port-{stream_port}")),
            None,
        ));
        guard.by_port.insert(
            stream_port,
            SessionCore {
                core: core.clone(),
                stream_port,
            },
        );
        info!(stream_port, "created daemon session core (port fallback)");
        core
    }

    fn find_serial_mismatch(
        &self,
        guard: &SessionMaps,
        normalized: &str,
        requested_stream_port: Option<u16>,
        legacy_android_port: u16,
    ) -> Option<SessionCore> {
        guard.by_serial.get(normalized).and_then(|existing| {
            let port_matches = requested_stream_port
                .map(|p| p == existing.stream_port)
                .unwrap_or(true);
            if port_matches {
                return None;
            }
            if requested_stream_port == Some(legacy_android_port) {
                info!(
                    serial = normalized,
                    requested_stream_port = legacy_android_port,
                    bound_stream_port = existing.stream_port,
                    "legacy stream_port alias query; keeping existing serial-bound core"
                );
                return None;
            }
            Some(existing.clone())
        })
    }

    fn reuse_serial_core_from_guard(
        guard: &SessionMaps,
        normalized: &str,
        requested_stream_port: Option<u16>,
        legacy_android_port: u16,
    ) -> Option<Arc<DaemonCore>> {
        let existing = guard.by_serial.get(normalized)?;
        Self::should_reuse_serial_binding(
            requested_stream_port,
            existing.stream_port,
            legacy_android_port,
        )
        .then(|| existing.core.clone())
    }

    async fn release_mismatched_serial_core(
        &self,
        normalized: &str,
        requested_stream_port: Option<u16>,
        existing: SessionCore,
    ) -> LaunchRequest {
        info!(
            serial = normalized,
            from_stream_port = existing.stream_port,
            requested_stream_port = requested_stream_port.unwrap_or(existing.stream_port),
            "releasing mismatched daemon session core for serial"
        );
        #[cfg(not(windows))]
        self.forget_core(&existing.core).await;
        let launch = existing.core.launch_request().await;
        let _ = existing.core.close().await;
        #[cfg(windows)]
        self.forget_core(&existing.core).await;
        launch
    }

    fn serves_another_device(guard: &SessionMaps, core: &Arc<DaemonCore>, serial: &str) -> bool {
        guard
            .by_serial
            .iter()
            .any(|(other, bound)| other != serial && Arc::ptr_eq(&bound.core, core))
    }

    /// The session that the device of `serial` has under another of its names.
    fn under_another_name<'a>(guard: &'a SessionMaps, serial: &str) -> Option<&'a SessionCore> {
        let device = device_of(serial);
        guard
            .by_serial
            .iter()
            .find(|(name, _)| {
                #[cfg(windows)]
                if WindowsProfile::current() == WindowsProfile::Preview {
                    return *name != serial && adb::same_transport(name, serial);
                }
                *name != serial && device_of(name) == device
            })
            .map(|(_, entry)| entry)
    }

    fn session_of_device<'a>(guard: &'a SessionMaps, serial: &str) -> Option<&'a SessionCore> {
        guard
            .by_serial
            .get(serial)
            .or_else(|| Self::under_another_name(guard, serial))
    }

    /// The session on a port as a device without one of its own may see it:
    /// never the one of another device.
    fn port_session_for(
        &self,
        guard: &SessionMaps,
        serial: &str,
        stream_port: u16,
    ) -> Option<Arc<DaemonCore>> {
        self.lookup_by_port_or_default(guard, stream_port)
            .filter(|core| !Self::serves_another_device(guard, core, serial))
    }

    fn bind_serial(guard: &mut SessionMaps, normalized: &str, entry: SessionCore) -> Arc<DaemonCore> {
        guard
            .by_serial
            .insert(normalized.to_string(), entry.clone());
        info!(
            serial = normalized,
            stream_port = entry.stream_port,
            "bound serial to existing daemon session core by requested stream port"
        );
        entry.core
    }

    /// The first stream port from the usual range that no session has.
    fn free_port(&self, guard: &SessionMaps) -> Option<u16> {
        let first = self.base_stream_port.saturating_add(2);
        (first..=u16::MAX).find(|&port| self.port_is_available(guard, port))
    }

    fn port_is_available(&self, guard: &SessionMaps, port: u16) -> bool {
        if port == self.control_port || guard.by_port.contains_key(&port) {
            return false;
        }
        #[cfg(windows)]
        return port != self.base_stream_port
            && WindowsProfile::current().accepts_session_port(port)
            && adb::windows_reverse_port_available(port);
        #[cfg(not(windows))]
        true
    }

    fn create_serial_core(
        &self,
        guard: &mut SessionMaps,
        normalized: &str,
        stream_port: u16,
    ) -> Arc<DaemonCore> {
        let core = Arc::new(DaemonCore::new_for_session(
            self.root.clone(),
            stream_port,
            self.control_port,
            Some(format!("serial-{normalized}")),
            Some(normalized.to_string()),
        ));
        let entry = SessionCore {
            core: core.clone(),
            stream_port,
        };
        guard
            .by_serial
            .insert(normalized.to_string(), entry.clone());
        guard.by_port.insert(stream_port, entry);
        info!(
            serial = normalized,
            stream_port, "created daemon session core"
        );
        core
    }

    /// Session that a request about an existing session refers to.
    ///
    /// Never creates, rebinds or stops one. A known device decides alone,
    /// because the port baked into the Android build may differ from the one
    /// the host uses. A serial without a session is looked up by port, but only
    /// among live streams of no device: the app remembers its port, which by
    /// now may serve another one.
    pub(crate) async fn find_session(
        &self,
        serial: Option<&str>,
        requested_stream_port: Option<u16>,
    ) -> Option<Arc<DaemonCore>> {
        let Some(serial) = Self::serial_key(serial) else {
            return self
                .resolve_core_readonly_without_serial(
                    self.normalize_requested_port(requested_stream_port),
                )
                .await;
        };
        let port = self.normalize_requested_port(requested_stream_port);
        let by_port = {
            let guard = self.maps().await;
            if let Some(existing) = Self::session_of_device(&guard, serial) {
                return Some(existing.core.clone());
            }
            self.port_session_for(&guard, serial, port?)?
        };
        by_port.is_live().await.then_some(by_port)
    }

    /// Store a config for a device without a session; its next /start uses it.
    pub(crate) fn save_config_for_next_start(
        &self,
        serial: Option<&str>,
        requested_stream_port: Option<u16>,
        patch: ConfigPatch,
    ) -> Result<ActiveConfig, CoreError> {
        let label = match Self::serial_key(serial) {
            Some(serial) => format!("serial-{serial}"),
            None => format!(
                "port-{}",
                self.normalize_requested_port(requested_stream_port)
                    .unwrap_or(self.base_stream_port)
            ),
        };
        DaemonCore::save_config_for_next_start(&self.root, &label, patch)
    }

    // NOSONAR S3776 - Session lookup logic requires nested conditionals
    pub(crate) async fn resolve_core_readonly(
        &self,
        serial: Option<&str>,
        requested_stream_port: Option<u16>,
    ) -> Option<Arc<DaemonCore>> {
        let requested_stream_port = self.normalize_requested_port(requested_stream_port);

        if let Some(normalized) = Self::serial_key(serial) {
            return self
                .resolve_core_readonly_by_serial(normalized, requested_stream_port)
                .await;
        }

        self.resolve_core_readonly_without_serial(requested_stream_port)
            .await
    }

    async fn resolve_core_readonly_without_serial(
        &self,
        requested_stream_port: Option<u16>,
    ) -> Option<Arc<DaemonCore>> {
        let guard = self.maps().await;
        if Self::allow_single_device_fallback(requested_stream_port) {
            if let Some(core) = Self::single_serial_core(&guard) {
                return Some(core);
            }
        }
        if let Some(stream_port) = requested_stream_port {
            return self.lookup_by_port_or_default(&guard, stream_port);
        }
        Some(self.default_core.clone())
    }

    async fn resolve_core_readonly_by_serial(
        &self,
        normalized: &str,
        requested_stream_port: Option<u16>,
    ) -> Option<Arc<DaemonCore>> {
        let guard = self.maps().await;
        if let Some(existing) = Self::session_of_device(&guard, normalized) {
            if let Some(port) = requested_stream_port.filter(|p| *p != existing.stream_port) {
                info!(
                    serial = normalized,
                    requested_stream_port = port,
                    bound_stream_port = existing.stream_port,
                    "readonly session query stream_port mismatch; using serial-bound core"
                );
            }
            return Some(existing.core.clone());
        }
        requested_stream_port.and_then(|port| self.port_session_for(&guard, normalized, port))
    }

    fn lookup_by_port_or_default(
        &self,
        guard: &SessionMaps,
        stream_port: u16,
    ) -> Option<Arc<DaemonCore>> {
        if stream_port == self.base_stream_port {
            return Some(self.default_core.clone());
        }
        guard
            .by_port
            .get(&stream_port)
            .map(|existing| existing.core.clone())
    }

    pub(crate) fn default_core(&self) -> Arc<DaemonCore> {
        self.default_core.clone()
    }

    /// Whether requests still reach this session. A stop takes it out, and so
    /// does a start of the same device elsewhere.
    pub(crate) async fn holds(&self, core: &Arc<DaemonCore>) -> bool {
        let guard = self.sessions.lock().await;
        let mut registered = guard.by_serial.values().chain(guard.by_port.values());
        Arc::ptr_eq(core, &self.default_core)
            || registered.any(|entry| Arc::ptr_eq(&entry.core, core))
    }

    pub(crate) async fn forget_core(&self, core: &Arc<DaemonCore>) {
        if Arc::ptr_eq(core, &self.default_core) {
            return;
        }
        let removed_serials = {
            let mut guard = self.sessions.lock().await;
            let serials: Vec<String> = guard
                .by_serial
                .iter()
                .filter(|(_, e)| Arc::ptr_eq(&e.core, core))
                .map(|(k, _)| k.clone())
                .collect();
            for s in &serials {
                guard.by_serial.remove(s);
            }
            guard.by_port.retain(|_, e| !Arc::ptr_eq(&e.core, core));
            serials
        };
        if !removed_serials.is_empty() {
            let mut guard = self.portal_output_by_serial.lock().await;
            for serial in removed_serials {
                guard.remove(&serial);
            }
        }
    }

    pub(crate) async fn stop_all(&self) {
        let mut cores = vec![self.default_core.clone()];
        {
            let guard = self.maps().await;
            for entry in guard.by_serial.values() {
                cores.push(entry.core.clone());
            }
            for entry in guard.by_port.values() {
                cores.push(entry.core.clone());
            }
        }
        let mut seen = HashSet::new();
        for core in cores {
            let key = Arc::as_ptr(&core) as usize;
            if seen.insert(key) {
                let _ = core.stop().await;
            }
        }
    }

    pub(crate) async fn map_wayland_output_for_serial(&self, serial: &str, output_name: &str) {
        let trimmed_serial = serial.trim();
        let trimmed_output = output_name.trim();
        if trimmed_serial.is_empty() || trimmed_output.is_empty() {
            return;
        }
        let mut guard = self.portal_output_by_serial.lock().await;
        guard.insert(trimmed_serial.to_string(), trimmed_output.to_string());
    }

    /// Holds back every lookup, so that a test can let several go at once.
    #[cfg(all(test, unix))]
    pub(crate) async fn paused(&self) -> impl Sized + '_ {
        self.sessions.lock().await
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_distinguishes_numeric_renames_from_transport_changes() {
        let root = std::env::temp_dir().join(format!("wb-registry-{}", std::process::id()));
        let default = Arc::new(DaemonCore::new(root.clone(), 25000, 25001));
        let registry = SessionRegistry::new(root, 25000, 25001, default);
        let wifi = "adb-TESTPAD-key._adb-tls-connect._tcp";
        let renamed = "adb-TESTPAD-key (2)._adb-tls-connect._tcp";
        let session = registry.resolve_core(Some(wifi), None).await.unwrap();
        let alias = registry.find_session(Some(renamed), None).await.unwrap();
        assert!(Arc::ptr_eq(&session, &alias));
        for other in ["TESTPAD", "adb-TESTPAD-other._adb-tls-connect._tcp"] {
            let found = registry.find_session(Some(other), Some(25002)).await;
            if WindowsProfile::current() == WindowsProfile::Preview {
                assert!(found.is_none(), "late Stop or report reached the wrong transport");
                assert!(matches!(
                    registry.resolve_core(Some(other), None).await,
                    Err(CoreError::UnsupportedHost(_))
                ));
                assert!(!session.is_closed());
                assert!(Arc::ptr_eq(
                    &session,
                    &registry.find_session(Some(wifi), None).await.unwrap()
                ));
            } else {
                assert!(Arc::ptr_eq(&session, &found.unwrap()));
            }
        }
        session.discard_failed_preview_start().await;
        if WindowsProfile::current() == WindowsProfile::Preview {
            assert!(session.is_closed());
            let usb = registry.resolve_core(Some("TESTPAD"), None).await.unwrap();
            assert!(!Arc::ptr_eq(&session, &usb));
            assert!(registry.find_session(Some(wifi), None).await.is_none());
        } else {
            assert!(!session.is_closed());
        }
    }

    #[test]
    fn preview_late_reports_do_not_fall_back_to_another_device() {
        assert!(SessionRegistry::allow_single_device_fallback(None));
        assert_eq!(
            SessionRegistry::allow_single_device_fallback(Some(25003)),
            WindowsProfile::current() == WindowsProfile::Standard
        );
    }
}
