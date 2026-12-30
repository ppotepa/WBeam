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

#[cfg(windows)]
impl Inner {
    fn begin_windows_preflight(&mut self, reason: StartReason) {
        // The panel may get a pending /start while adb is still busy. Publish
        // the new ID and state together, so the panel follows this same run
        // through spawn and late output from the old child is ignored.
        self.run_id = self.run_id.saturating_add(1);
        self.state = STATE_STARTING.to_string();
        self.effective_runtime_config = None;
        if reason != StartReason::AutoReconnect {
            self.last_error.clear();
        }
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

    /// A rejected Preview start must not reserve a transport indefinitely.
    /// Leave any concurrent start, active stream or pending stop untouched.
    #[cfg(windows)]
    pub async fn discard_failed_preview_start(&self) {
        if WindowsProfile::current() != WindowsProfile::Preview || self.target_serial.is_none() {
            return;
        }
        let Ok(_transition) = self.lifecycle.try_lock() else {
            return;
        };
        {
            let inner = self.inner.lock().await;
            if self.is_closed() || !inner.is_inactive() {
                return;
            }
        }
        self.tear_down(true).await;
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
        let process = {
            let mut inner = self.inner.lock().await;
            if self.is_closed() {
                return self.status_from_inner(&inner);
            }
            inner.state = STATE_STOPPING.to_string();
            inner.stream_process()
        };
        if let Some(process) = process {
            process.terminate().await;
        }
        #[cfg(windows)]
        self.release_windows_session().await;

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
        #[cfg(windows)]
        {
            inner.child_stop = None;
        }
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
        #[cfg(windows)]
        {
            // A restart can fail its ADB preflight with the previous child still alive.
            let process = self.inner.lock().await.stream_process();
            self.stop_existing_process(process).await;
            self.release_windows_session().await;
        }
        let mut inner = self.inner.lock().await;
        self.clear_run(&mut inner);
        inner.state = STATE_IDLE.to_string();
        inner.last_error = message;
    }

    #[cfg(windows)]
    pub(crate) async fn stop_virtual_display_if_any(&self) {
        let runtime = self.inner.lock().await.display_runtime.take();
        if let Some(display_backends::RuntimeHandle::WindowsVirtualMonitor(monitor)) = runtime {
            monitor.stop().await;
        }
    }

    /// The caller holds the lifecycle lock. Retire the credentials before
    /// another session can acquire this port.
    #[cfg(windows)]
    pub(crate) async fn release_windows_session(&self) {
        self.stop_virtual_display_if_any().await;
        {
            let mut inner = self.inner.lock().await;
            if inner.touch_session_epoch_ms.take().is_some() {
                if let Err(error) = self.invalidate_windows_touch_session() {
                    warn!(%error, stream_port = self.stream_port, "could not remove Windows touch session file");
                }
            }
            if std::mem::take(&mut inner.owns_session_key) {
                if let Err(error) = std::fs::remove_file(self.windows_session_path()) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        warn!(%error, stream_port = self.stream_port, "could not remove Windows session key");
                    }
                }
            }
        }
        self.windows_reverse.revoke().await;
    }

    #[cfg(windows)]
    fn windows_session_path(&self) -> PathBuf {
        windows_user_data_dir().join(format!("wbeam-session-{}", self.stream_port))
    }

    /// This authenticates video and control. Touch has its own USB-only grant.
    #[cfg(windows)]
    fn publish_windows_session_key(path: &Path) -> std::io::Result<()> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
        let key = format!("{:032x}", u128::from_be_bytes(bytes));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let pending = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = OpenOptions::new().write(true).create_new(true).open(&pending)?;
        let written = file.write_all(format!("key={key}\ntouch=0\n").as_bytes());
        drop(file);
        let publish = written.and_then(|_| std::fs::rename(&pending, path));
        if publish.is_err() {
            let _ = std::fs::remove_file(pending);
        }
        publish
    }

    #[cfg(windows)]
    fn can_use_windows_touch(&self, benchmark_mode: bool) -> bool {
        !benchmark_mode && self.target_serial.as_deref().is_some_and(adb::is_usb_serial)
    }

    #[cfg(windows)]
    fn invalidate_windows_touch_session(&self) -> std::io::Result<()> {
        let path = windows_user_data_dir()
            .join("sessions")
            .join(format!("wbeam-session-{}", self.stream_port));
        match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    async fn touch_reverse_refresh(&self) {
        let mut inner = self.inner.lock().await;
        inner.last_reverse_refresh_at = Some(Instant::now());
    }

    #[cfg(not(windows))]
    fn spawn_reverse_refresh(&self, ticket: u64) {
        let core = self.clone();
        tokio::spawn(async move {
            core.refresh_reverse("start", ticket).await;
        });
    }

    pub(crate) async fn refresh_reverse(&self, reason: &str, ticket: u64) {
        #[cfg(windows)]
        if let Some(serial) = self.target_serial.as_deref() {
            if let Err(error) = self.windows_reverse.refresh(ticket, &self.stop_requests, serial, self.control_port, reason).await {
                warn!(%serial, %error, reason, "could not renew ADB reverse mappings");
            }
        }
        #[cfg(not(windows))]
        {
            let _ = ticket;
            adb::ensure_usb_reverse(self.stream_port, self.control_port, reason, self.target_serial.as_deref()).await;
        }
    }

    async fn begin_start_attempt(
        &self,
        cfg: &ActiveConfig,
        launch: &LaunchRequest,
        launch_size: &str,
        capture_backend: &str,
        reason: StartReason,
        rate: Option<RateControl>,
    ) -> (u64, Option<proc::StreamProcess>) {
        let (run_id, existing_process, provisional_effective) = {
            let mut inner = self.inner.lock().await;
            let existing_process = inner.stream_process();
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
            #[cfg(not(windows))]
            {
                inner.run_id = inner.run_id.saturating_add(1);
            }
            let run_id = inner.run_id;
            inner.run_started_at = Some(Instant::now());
            inner.stream_started_at = None;
            inner.telemetry_file = telemetry::open_telemetry_file(run_id);
            inner.last_output_at = Some(Instant::now());
            inner.last_streaming_line_at = None;
            inner.no_present_streak = 0;
            inner.pending_runtime_snapshot_reason = reason.as_str().to_string();
            #[cfg(windows)]
            let capture_backend = if launch.is_benchmark() { "benchmark_game" } else { capture_backend };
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
            (run_id, existing_process, provisional_effective)
        };
        self.persist_effective_runtime_snapshot(run_id, &provisional_effective);

        let _ = config_store::persist_config(&self.runtime_config_path, cfg)
            .map_err(|e| tracing::warn!("persist config: {e}"));
        (run_id, existing_process)
    }

    pub(crate) async fn stop_existing_process(&self, existing_process: Option<proc::StreamProcess>) {
        if let Some(process) = existing_process {
            let pid = process.pid;
            process.terminate().await;
            let mut inner = self.inner.lock().await;
            if inner.current_pid == Some(pid) {
                inner.current_pid = None;
                #[cfg(windows)]
                {
                    inner.child_stop = None;
                }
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
        #[cfg(windows)]
        let benchmark_mode = launch.is_benchmark();
        self.ensure_start_supported(
            &capture_backend,
            #[cfg(windows)]
            &launch,
            #[cfg(windows)]
            &cfg.cursor_mode,
        ).await?;
        #[cfg(windows)]
        if let Some(serial) = self.target_serial.as_deref() {
            if !WindowsProfile::current().accepts_session_port(self.stream_port) {
                return Err(CoreError::Io(format!("Windows stream port {} is reserved", self.stream_port)));
            }
            self.windows_reverse.reserve(self.stream_port, ticket, serial).await.map_err(|error| {
                CoreError::Io(format!("Reserve Windows video port {}: {error}", self.stream_port))
            })?;
        } else if !adb::windows_reverse_port_available(self.stream_port) {
            return Err(CoreError::Io(format!("Windows video port {} is reserved for a previous ADB session", self.stream_port)));
        }
        #[cfg(windows)]
        {
            // End the previous Windows child before publishing the replacement
            // ID and credentials. Health must not report the old PID as alive
            // for the new run, including during no-picture recovery.
            let process = self.inner.lock().await.stream_process();
            self.stop_existing_process(process).await;
        }
        if self.stop_ticket() != ticket {
            return Err(CoreError::StartCancelled);
        }
        {
            // adb can take seconds; callers polling meanwhile must not see IDLE.
            let mut inner = self.inner.lock().await;
            #[cfg(windows)]
            if reason == StartReason::StartRequest {
                // A restart must keep the key already held by the device.
                if let Err(error) = Self::publish_windows_session_key(&self.windows_session_path()) {
                    let message = format!("Windows session key creation failed: {error}");
                    drop(inner);
                    self.mark_start_failed(message.clone()).await;
                    return Err(CoreError::Io(message));
                }
                inner.owns_session_key = true;
            }
            #[cfg(windows)]
            if reason.is_user_request()
                && (self.can_use_windows_touch(benchmark_mode) || inner.touch_session_epoch_ms.is_some())
            {
                // Invalidate a file left by an interrupted session before the
                // UI sees STARTING and provisions the key for this run.
                if let Err(error) = self.invalidate_windows_touch_session() {
                    let error = format!("Windows touch session cleanup failed: {error}");
                    drop(inner);
                    self.mark_start_failed(error.clone()).await;
                    return Err(CoreError::Io(error));
                }
                inner.touch_session_epoch_ms = self.can_use_windows_touch(benchmark_mode).then(now_unix_ms);
            }
            #[cfg(windows)]
            if benchmark_mode {
                inner.touch_session_epoch_ms = None;
            }
            #[cfg(windows)]
            inner.begin_windows_preflight(reason);
            #[cfg(not(windows))]
            {
                inner.state = STATE_STARTING.to_string();
            }
            inner.run_started_at = Some(Instant::now());
        }
        self.touch_reverse_refresh().await;
        #[cfg(windows)]
        if let Some(serial) = self.target_serial.as_deref() {
            // The server already detaches long-running starts. Do not begin
            // capture until all device ports have been checked and reserved.
            if let Err(error) = self.windows_reverse.refresh(ticket, &self.stop_requests, serial, self.control_port, "start").await {
                let message = format!("Windows ADB reverse failed: {error}");
                self.mark_start_failed(message.clone()).await;
                return Err(CoreError::Io(message));
            }
        }
        // Do not block /start HTTP response on adb reverse, because Android API17
        // client timeout is short (~1.5s) and reverse may fail/lag on tethered links.
        #[cfg(not(windows))]
        self.spawn_reverse_refresh(ticket);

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

        let (run_id, existing_process) = self
            .begin_start_attempt(&cfg, &launch, &launch_size, &capture_backend, reason, rate)
            .await;
        self.stop_existing_process(existing_process).await;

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
        #[cfg(windows)]
        let monitor_handle = {
            self.stop_virtual_display_if_any().await;
            let serial = self.target_serial.as_deref().unwrap_or("default");
            let activation = if benchmark_mode {
                display_backends::Activation::default()
            } else {
                let result = tokio::select! {
                    biased;
                    _ = self.stop_requested(ticket) => return Err(CoreError::StartCancelled),
                    activation = display_backends::windows::activate(requested_mode, serial, &launch_size) => activation,
                };
                match result {
                    Ok(activation) => activation,
                    Err(error) => {
                        let error = match error {
                            display_backends::ActivationError::Unsupported(msg) => CoreError::UnsupportedHost(msg),
                            display_backends::ActivationError::Failed(msg) => CoreError::Spawn(msg),
                        };
                        self.mark_start_failed(error.to_string()).await;
                        return Err(error);
                    }
                }
            };
            self.inner.lock().await.display_runtime = activation.runtime_handle;
            activation.monitor_handle
        };
        #[cfg(not(windows))]
        let wayland_virtual_source =
            capture_backend == "wayland_portal" && requested_mode.is_virtual();
        #[cfg(not(windows))]
        let restore_token_file = self.restore_token_file(wayland_virtual_source);
        #[cfg(not(windows))]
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
            #[cfg(not(windows))]
            wayland_virtual_source,
            #[cfg(not(windows))]
            &restore_token_file,
        );
        if let Some(model) = model {
            cmd.arg(format!("--device-name={model}"));
        }
        #[cfg(windows)]
        {
            if benchmark_mode {
                cmd.arg("--benchmark-game");
            }
            if let Some(handle) = monitor_handle {
                cmd.arg("--monitor-handle").arg(handle.to_string());
            }
            if let Some(epoch) = self.inner.lock().await.touch_session_epoch_ms {
                cmd.env("WBEAM_TOUCH_SESSION_EPOCH_MS", epoch.to_string());
            } else {
                cmd.env("WBEAM_TOUCH_DISABLED", "1");
            }
        }
        #[cfg(not(windows))]
        if let Some(monitor) = launch.monitor.as_ref().filter(|_| !requested_mode.is_virtual()) {
            cmd.arg("--monitor").arg(monitor);
        }
        self.spawn_stream_child(run_id, cmd).await
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[tokio::test]
    async fn windows_pending_start_keeps_its_new_run_id_through_late_child_events() {
        let core = DaemonCore::new(std::env::temp_dir(), 25002, 25001);
        {
            let mut inner = core.inner.lock().await;
            inner.run_id = 7;
            inner.last_error = "old run failed".into();
            inner.begin_windows_preflight(StartReason::StartRequest);
        }
        let pending = core.status().await.base;
        assert_eq!(pending.state, STATE_STARTING);
        assert_eq!(pending.run_id, 8);
        assert!(pending.last_error.is_empty());
        core.on_stream_output(7, "Streaming Windows mirror").await;
        core.handle_child_exit(7, 1).await;
        let health = core.health().await;
        assert_eq!(health.base.run_id, pending.run_id);
        assert_eq!(health.base.state, STATE_STARTING);
        assert!(!health.stream_process_alive);
        core.on_stream_output(8, "Streaming Windows mirror").await;
        let ready = core.status().await.base;
        assert_eq!(ready.run_id, pending.run_id);
        assert_eq!(ready.state, STATE_STREAMING);
    }

    #[test]
    fn a_new_windows_session_replaces_the_old_key_without_granting_touch() {
        let dir = std::env::temp_dir().join(format!("wbeam-key-test-{}", std::process::id()));
        let path = dir.join("wbeam-session-25002");
        let publish = || {
            DaemonCore::publish_windows_session_key(&path).unwrap();
            let contents = std::fs::read_to_string(&path).unwrap();
            let key = contents.strip_prefix("key=").unwrap().strip_suffix("\ntouch=0\n").unwrap();
            assert_eq!(key.len(), 32);
            assert!(key.bytes().all(|byte| byte.is_ascii_hexdigit()));
            key.to_owned()
        };
        let first = publish();
        let next = publish();
        assert!(first != next);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn benchmark_and_windows_capture_are_explicit_and_preserve_mode_on_reconnect() {
        for mode in ["benchmark_game", "benchmark"] {
            let request = StartOverrides {
                display_mode: Some(mode.into()),
                capture_backend: Some("windows".into()),
                ..Default::default()
            };
            let launch = request.apply_to(&LaunchRequest::default()).unwrap();
            assert!(launch.is_benchmark());
            assert_eq!(launch.capture_backend.as_deref(), Some("windows"));
            assert!(StartOverrides::default().apply_to(&launch).unwrap().is_benchmark());
        }
        let request = StartOverrides { monitor: Some("DP-1".into()), ..Default::default() };
        assert!(matches!(request.validate(), Err(CoreError::Validation(ValidationError::InvalidMonitor(_)))));
    }
}
