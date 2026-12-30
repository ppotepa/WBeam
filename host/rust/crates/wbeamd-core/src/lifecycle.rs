//! Start, apply and stop of a session.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartReason {
    StartRequest,
    ApplyRequest,
    AutoReconnect,
    /// The device received frames but showed none.
    NoPicture,
}

impl StartReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::StartRequest => "start_request",
            Self::ApplyRequest => "apply_request",
            Self::AutoReconnect => "auto_reconnect",
            Self::NoPicture => "no_picture",
        }
    }

    pub(crate) fn is_user_request(self) -> bool {
        matches!(self, Self::StartRequest | Self::ApplyRequest)
    }
}

impl DaemonCore {
    /// Run a lifecycle transition in its own task. The HTTP server drops a
    /// handler when its client times out, and a transition cut off between
    /// killing the old streamer and tracking the new one leaves an orphan.
    async fn run_detached<T: Send + 'static>(
        transition: impl std::future::Future<Output = Result<T, CoreError>> + Send + 'static,
    ) -> Result<T, CoreError> {
        match tokio::spawn(transition).await {
            Ok(result) => result,
            Err(err) => Err(CoreError::Io(format!("session task failed: {err}"))),
        }
    }

    pub(crate) fn stop_ticket(&self) -> u64 {
        *self.stop_requests.borrow()
    }

    /// Resolves once a stop was requested after `ticket` was taken.
    async fn stop_requested(&self, ticket: u64) {
        let mut requests = self.stop_requests.subscribe();
        // The sender lives as long as `self`, so this cannot fail.
        let _ = requests.wait_for(|current| *current != ticket).await;
    }

    pub async fn start(&self, patch: ConfigPatch) -> Result<StatusResponse, CoreError> {
        self.start_with(patch, StartOverrides::default()).await
    }

    pub async fn start_with(
        &self,
        patch: ConfigPatch,
        overrides: StartOverrides,
    ) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        let ticket = self.stop_ticket();
        Self::run_detached(async move { core.start_transition(patch, overrides, ticket).await })
            .await
    }

    async fn start_transition(
        &self,
        patch: ConfigPatch,
        overrides: StartOverrides,
        ticket: u64,
    ) -> Result<StatusResponse, CoreError> {
        let _transition = self.lifecycle.lock().await;
        let (cfg, launch) = {
            let inner = self.inner.lock().await;
            if self.is_closed() {
                return Err(CoreError::SessionClosed);
            }
            if self.stop_ticket() != ticket {
                return Ok(self.status_from_inner(&inner));
            }

            let mut launch = overrides.apply_to(&inner.launch)?;
            let names_size = patch.size.is_some();
            let patch = self.oriented_patch(patch, &launch);
            let cfg = match validate_config_with_presets(
                patch,
                &inner.active_config,
                &inner.presets,
            ) {
                Ok(cfg) => cfg,
                Err(ValidationError::InvalidProfile) => {
                    // Runtime config can be stale (e.g. old pre-default profile names).
                    // Auto-heal to a valid preset so /start does not hard-fail.
                    let fallback = default_config_from_presets(&inner.presets);
                    warn!(
                        invalid_profile = %inner.active_config.profile,
                        fallback_profile = %fallback.profile,
                        "invalid runtime profile; auto-healing to fallback"
                    );
                    fallback
                }
                Err(err) => return Err(err.into()),
            };
            if names_size {
                launch.explicit_size = Some(cfg.size.clone());
            } else if !inner.is_live() {
                launch.explicit_size = None;
            }

            let already_running = inner.current_pid.is_some()
                && inner.is_live()
                && same_settings(&cfg, &inner.active_config)
                && self.is_same_launch(&launch, &inner.launch);
            if already_running {
                return Ok(self.status_from_inner(&inner));
            }
            (cfg, launch)
        };
        self.finish_requested_start(cfg, launch, StartReason::StartRequest, ticket)
            .await
    }

    async fn finish_requested_start(
        &self,
        cfg: ActiveConfig,
        launch: LaunchRequest,
        reason: StartReason,
        ticket: u64,
    ) -> Result<StatusResponse, CoreError> {
        match self.start_with_config(cfg, launch, reason, ticket).await {
            // The stop that cancelled this start decides the final state.
            Ok(()) | Err(CoreError::StartCancelled) => Ok(self.status().await),
            Err(err) => Err(err),
        }
    }

    pub async fn apply(&self, patch: ConfigPatch) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        let ticket = self.stop_ticket();
        Self::run_detached(async move { core.apply_transition(patch, ticket).await }).await
    }

    async fn apply_transition(
        &self,
        patch: ConfigPatch,
        ticket: u64,
    ) -> Result<StatusResponse, CoreError> {
        let _transition = self.lifecycle.lock().await;
        let (cfg, launch) = {
            let mut inner = self.inner.lock().await;
            if self.is_closed() {
                return Err(CoreError::SessionClosed);
            }
            let patch = self.oriented_patch(patch, &inner.launch);
            let cfg = validate_config_with_presets(patch, &inner.active_config, &inner.presets)?;
            if same_settings(&cfg, &inner.active_config) || self.stop_ticket() != ticket {
                return Ok(self.status_from_inner(&inner));
            }
            if !inner.is_live() {
                inner.active_config = cfg.clone();
                inner.reset_recovery();
                let status = self.status_from_inner(&inner);
                drop(inner);
                let _ = config_store::persist_config(&self.runtime_config_path, &cfg)
                    .map_err(|e| tracing::warn!("persist config: {e}"));
                return Ok(status);
            }
            inner.metrics.restart_count = inner.metrics.restart_count.saturating_add(1);
            (cfg, inner.launch.clone())
        };
        self.finish_requested_start(cfg, launch, StartReason::ApplyRequest, ticket)
            .await
    }

    /// Validate `patch` against a stored session config and store the result,
    /// for a device that has no session yet. The next /start loads it.
    pub fn save_config_for_next_start(
        root: &Path,
        session_label: &str,
        patch: ConfigPatch,
    ) -> Result<ActiveConfig, CoreError> {
        let path = runtime_config_path_for_session(root, Some(session_label));
        let presets = wbeamd_api::presets();
        let current = config_store::load_runtime_config_with_presets(&path, &presets)
            .unwrap_or_else(|| default_config_from_presets(&presets));
        let cfg = validate_config_with_presets(patch, &current, &presets)?;
        config_store::persist_config(&path, &cfg).map_err(CoreError::Io)?;
        Ok(cfg)
    }

    pub async fn stop(&self) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        Self::run_detached(async move { Ok(core.stop_transition(false).await) }).await
    }

    /// Stop for good: a start that reaches this session later is refused with
    /// `SessionClosed`, so it cannot run a stream nobody can look up.
    pub async fn close(&self) -> Result<StatusResponse, CoreError> {
        let core = self.clone();
        Self::run_detached(async move { Ok(core.stop_transition(true).await) }).await
    }

    async fn stop_transition(&self, close: bool) -> StatusResponse {
        // Cancel a start that holds the lifecycle lock instead of waiting for it.
        self.stop_requests.send_modify(|count| *count += 1);
        {
            let mut inner = self.inner.lock().await;
            if inner.is_live() {
                inner.state = STATE_STOPPING.to_string();
                inner.metrics.stop_count = inner.metrics.stop_count.saturating_add(1);
                inner.suppress_auto_start_until = Some(Instant::now() + self.stop_cooldown);
            }
        }

        let _transition = self.lifecycle.lock().await;
        self.tear_down(close).await
    }

    /// End the streamer and its display. The caller holds the lifecycle lock.
    pub(crate) async fn tear_down(&self, close: bool) -> StatusResponse {
        let pid = {
            let mut inner = self.inner.lock().await;
            inner.state = STATE_STOPPING.to_string();
            inner.current_pid
        };
        if let Some(pid) = pid {
            proc::terminate_pid(pid).await;
        }

        let mut inner = self.inner.lock().await;
        if close {
            self.closed.send_replace(true);
        }
        self.clear_run(&mut inner);
        inner.state = STATE_IDLE.to_string();
        inner.auto_restarts = 0;
        inner.launch.explicit_size = None;
        inner.last_error.clear();
        self.status_from_inner(&inner)
    }

    /// Drop everything that belongs to the streamer process of the last run.
    pub(crate) fn clear_run(&self, inner: &mut Inner) {
        inner.current_pid = None;
        // Cancel pipe-reader tasks — the child process is gone so further reads
        // would only delay cleanup or hold DaemonCore refs unnecessarily.
        for h in inner.pipe_reader_handles.drain(..) {
            h.abort();
        }
        inner.client_connected = false;
        inner.rate_to_streamer = None;
        inner.run_started_at = None;
        inner.stream_started_at = None;
        inner.last_output_at = None;
        inner.last_streaming_line_at = None;
        inner.telemetry_file = None; // P2.3: flush+close
        inner.no_present_streak = 0;
        inner.stream_error = None;
    }

    pub(crate) async fn mark_start_failed(&self, message: String) {
        let mut inner = self.inner.lock().await;
        self.clear_run(&mut inner);
        inner.state = STATE_IDLE.to_string();
        inner.last_error = message;
    }

    async fn touch_reverse_refresh(&self) {
        let mut inner = self.inner.lock().await;
        inner.last_reverse_refresh_at = Some(Instant::now());
    }

    fn spawn_reverse_refresh(&self) {
        let stream_port = self.stream_port;
        let control_port = self.control_port;
        let target_serial = self.target_serial.clone();
        tokio::spawn(async move {
            adb::ensure_usb_reverse(
                stream_port,
                control_port,
                "start",
                target_serial.as_deref(),
            )
            .await;
        });
    }

    async fn begin_start_attempt(
        &self,
        cfg: &ActiveConfig,
        launch: &LaunchRequest,
        launch_size: &str,
        capture_backend: &str,
        reason: StartReason,
        rate: Option<RateControl>,
    ) -> (u64, Option<u32>) {
        let (run_id, existing_pid, provisional_effective) = {
            let mut inner = self.inner.lock().await;
            let existing_pid = inner.current_pid;
            if reason.is_user_request() {
                inner.reset_recovery();
                inner.auto_restarts = 0;
                inner.device_missing_since = None;
            }
            // Keep the crash reason readable while the session restarts itself.
            if reason != StartReason::AutoReconnect {
                inner.last_error.clear();
            }
            inner.active_config = cfg.clone();
            inner.launch = launch.clone();
            inner.stream_error = None;
            inner.client_connected = false;
            inner.reset_run_metrics();
            inner.metrics.adaptive_level = rate.as_ref().map_or(0, RateControl::level);
            inner.rate = rate;
            inner.state = STATE_STARTING.to_string();
            inner.metrics.start_count = inner.metrics.start_count.saturating_add(1);
            inner.run_id = inner.run_id.saturating_add(1);
            let run_id = inner.run_id;
            inner.run_started_at = Some(Instant::now());
            inner.stream_started_at = None;
            inner.telemetry_file = telemetry::open_telemetry_file(run_id);
            inner.last_output_at = Some(Instant::now());
            inner.last_streaming_line_at = None;
            inner.no_present_streak = 0;
            inner.pending_runtime_snapshot_reason = reason.as_str().to_string();
            let provisional_effective = EffectiveRuntimeConfig {
                requested_encoder: cfg.encoder.clone(),
                resolved_backend: "unknown".to_string(),
                raw_format: "unknown".to_string(),
                size: launch_size.to_string(),
                fps: cfg.fps,
                bitrate_kbps: cfg.bitrate_kbps,
                cursor_mode: cfg.cursor_mode.clone(),
                gop: (cfg.fps / 8).max(6),
                stream_mode: "unknown".to_string(),
                queue_max_buffers: 0,
                queue_max_time_ms: 0,
                appsink_max_buffers: 0,
                appsink_drop: false,
                appsink_sync: false,
                capture_backend: capture_backend.to_string(),
                parse_mode: "unknown".to_string(),
                timeout_pull_ms: 0,
                timeout_write_ms: 0,
                timeout_disconnect: false,
                videorate_drop_only: false,
                pipewire_keepalive_ms: 0,
                snapshot_unix_ms: now_unix_ms(),
                snapshot_reason: format!("{}:provisional", reason.as_str()),
            };
            inner.effective_runtime_config = Some(provisional_effective.clone());
            (run_id, existing_pid, provisional_effective)
        };
        self.persist_effective_runtime_snapshot(run_id, &provisional_effective);

        let _ = config_store::persist_config(&self.runtime_config_path, cfg)
            .map_err(|e| tracing::warn!("persist config: {e}"));
        (run_id, existing_pid)
    }

    pub(crate) async fn stop_existing_process(&self, existing_pid: Option<u32>) {
        if let Some(pid) = existing_pid {
            proc::terminate_pid(pid).await;
            let mut inner = self.inner.lock().await;
            if inner.current_pid == Some(pid) {
                inner.current_pid = None;
            }
        }
        // The streamer binds its selected address before capture starts. A
        // wildcard preflight would conflict with unrelated interfaces, and
        // owning the same port never grants permission to terminate a process.
    }

    /// Replace the running streamer. The caller holds the lifecycle lock.
    pub(crate) async fn start_with_config(
        &self,
        cfg: ActiveConfig,
        launch: LaunchRequest,
        reason: StartReason,
        ticket: u64,
    ) -> Result<(), CoreError> {
        let requested_mode = launch.mode();
        let capture_backend = self.resolve_start_capture_backend(&launch);
        self.ensure_start_supported(&capture_backend).await?;
        {
            // adb can take seconds; callers polling meanwhile must not see IDLE.
            let mut inner = self.inner.lock().await;
            inner.state = STATE_STARTING.to_string();
            inner.run_started_at = Some(Instant::now());
        }
        self.touch_reverse_refresh().await;
        // Do not block /start HTTP response on adb reverse, because Android API17
        // client timeout is short (~1.5s) and reverse may fail/lag on tethered links.
        self.spawn_reverse_refresh();

        let ((launch_size, dpi, wifi), model) = tokio::select! {
            biased;
            _ = self.stop_requested(ticket) => return Err(CoreError::StartCancelled),
            found = async {
                tokio::join!(
                    self.resolve_launch_size(&cfg, &launch, &capture_backend),
                    adb::device_model(self.target_serial.as_deref()),
                )
            } => found,
        };

        let mut cfg = cfg;
        let rate = (cfg.profile == ADAPTIVE_PROFILE).then(|| {
            let ceiling = default_bitrate_kbps(&launch_size, cfg.fps, &cfg.encoder, wifi);
            // A restart of the session's own keeps what it had come down to.
            let start_at = if reason.is_user_request() {
                self.carried_rate(wifi).unwrap_or(ceiling)
            } else {
                cfg.bitrate_kbps
            };
            RateControl::new(ceiling, start_at, wifi)
        });
        if let Some(rate) = &rate {
            cfg.bitrate_kbps = rate.rate();
        }

        let (run_id, existing_pid) = self
            .begin_start_attempt(&cfg, &launch, &launch_size, &capture_backend, reason, rate)
            .await;
        self.stop_existing_process(existing_pid).await;

        let rust_streamer_bin = match self.rust_streamer_bin_path() {
            Ok(path) => path,
            Err(err) => {
                self.mark_start_failed(err.to_string()).await;
                return Err(err);
            }
        };
        info!(
            streamer = %rust_streamer_bin.display(),
            capture_backend,
            "starting streamer process"
        );
        let wayland_virtual_source =
            capture_backend == "wayland_portal" && requested_mode.is_virtual();
        let restore_token_file = self.restore_token_file(wayland_virtual_source);
        if capture_backend == "wayland_portal" {
            // Who asks for a mirror may want another screen than last time.
            // Automatic restarts and changed settings keep the choice.
            let choose_again = reason == StartReason::StartRequest && !wayland_virtual_source;
            if let Err(err) = prepare_restore_token_file(&restore_token_file, choose_again) {
                warn!(path = %restore_token_file.display(), error = %err, "cannot prepare the portal token file");
            }
        }
        // To mirror, GNOME and KDE are asked the way the portal is: the streamer
        // then shows the screen without a question.
        let mirrors_itself =
            matches!(capture_backend.as_str(), "gnome" | "kde") && !requested_mode.is_virtual();
        let mut cmd = self.build_streamer_command(
            rust_streamer_bin,
            &cfg,
            &launch_size,
            dpi,
            if mirrors_itself { "wayland_portal" } else { &capture_backend },
            wayland_virtual_source,
            &restore_token_file,
        );
        if let Some(model) = model {
            cmd.arg(format!("--device-name={model}"));
        }
        if let Some(monitor) = launch.monitor.as_ref().filter(|_| !requested_mode.is_virtual()) {
            cmd.arg("--monitor").arg(monitor);
        }
        self.spawn_stream_child(run_id, cmd).await
    }
}
