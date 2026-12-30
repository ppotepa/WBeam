//! The answers about a session and this computer, with the texts in them.

use super::*;

impl DaemonCore {
    pub async fn status(&self) -> StatusResponse {
        let inner = self.inner.lock().await;
        self.status_from_inner(&inner)
    }

    pub(crate) fn status_from_inner(&self, inner: &Inner) -> StatusResponse {
        StatusResponse {
            base: self.base_from_inner(inner),
            ok: true,
        }
    }

    pub fn stream_port(&self) -> u16 {
        self.stream_port
    }

    pub async fn health(&self) -> HealthResponse {
        let inner = self.inner.lock().await;
        HealthResponse {
            base: self.base_from_inner(&inner),
            ok: true,
            service: "wbeamd-rust".to_string(),
            build_revision: proc::build_revision(),
            stream_process_alive: inner.current_pid.is_some(),
        }
    }

    pub async fn host_probe(&self) -> HostProbeResponse {
        let host_probe = self.host.get();
        let monitors = if host_probe.gnome_display {
            monitors::of_gnome().await
        } else if host_probe.kde_display {
            monitors::of_kde(&crate::infra::host_probe::evdi_connectors()).await
        } else {
            Vec::new()
        };
        let inner = self.inner.lock().await;
        let evdi_available = crate::infra::host_probe::HostProbe::evdi_device_available();
        let portal_can_extend = host_probe
            .supports_capture_backend("wayland_portal")
            .then(crate::infra::portal_sources::can_add_display)
            .flatten();
        HostProbeResponse {
            base: self.base_from_inner(&inner),
            ok: true,
            os: host_probe.os_name().to_string(),
            session: host_probe.session_name().to_string(),
            desktop: host_probe.desktop_name().to_string(),
            capture_mode: host_probe.capture_mode_name().to_string(),
            remote: host_probe.is_remote,
            display: host_probe.display.clone(),
            wayland_display: host_probe.wayland_display.clone(),
            supported: host_probe.supports_streaming(),
            available_backends: host_probe
                .available_backends()
                .iter()
                .map(|s| s.to_string())
                .collect(),
            evdi_available,
            portal_can_extend,
            monitors,
        }
    }

    pub async fn virtual_probe(&self) -> VirtualDisplayProbeResponse {
        let host_probe = self.host.get();
        let backend = host_probe.capture_mode_name().to_string();
        let probe = display_backends::virtual_monitor_probe(&host_probe);

        VirtualDisplayProbeResponse {
            base: self.base_response().await,
            ok: true,
            host_backend: backend,
            virtual_supported: probe.supported,
            resolver: probe.resolver,
            missing_deps: probe.missing_deps,
            install_hint: probe.hint,
        }
    }

    pub async fn virtual_doctor(&self) -> VirtualDisplayDoctorResponse {
        let probe = self.virtual_probe().await;
        let (ok, message, actionable) = if probe.virtual_supported {
            (true, "Virtual desktop backend is ready.".to_string(), false)
        } else if !probe.missing_deps.is_empty() {
            (
                false,
                format!("Missing dependency: {}", probe.missing_deps.join(", ")),
                true,
            )
        } else {
            (false, probe.install_hint.clone(), false)
        };

        VirtualDisplayDoctorResponse {
            base: probe.base,
            ok,
            message,
            actionable,
            host_backend: probe.host_backend,
            resolver: probe.resolver,
            missing_deps: probe.missing_deps,
            install_hint: probe.install_hint,
        }
    }

    pub async fn presets(&self) -> PresetsResponse {
        let inner = self.inner.lock().await;
        PresetsResponse {
            base: self.base_from_inner(&inner),
            ok: true,
            presets: inner.presets.clone(),
            valid: valid_values(),
        }
    }

    pub async fn error_response(&self, error: impl Into<String>) -> ErrorResponse {
        let inner = self.inner.lock().await;
        ErrorResponse {
            base: self.base_from_inner(&inner),
            ok: false,
            error: error.into(),
        }
    }

    pub(crate) fn base_from_inner(&self, inner: &Inner) -> BaseResponse {
        BaseResponse {
            state: inner.state.clone(),
            active_config: inner.active_config.clone(),
            effective_runtime_config: inner.effective_runtime_config.clone(),
            host_name: inner.host_name.clone(),
            uptime: inner.started_at.elapsed().as_secs(),
            run_id: inner.run_id,
            last_error: inner.last_error.clone(),
            target_serial: self.target_serial.clone(),
            stream_port: self.stream_port,
            control_port: self.control_port,
        }
    }

    async fn base_response(&self) -> BaseResponse {
        let inner = self.inner.lock().await;
        self.base_from_inner(&inner)
    }
}
