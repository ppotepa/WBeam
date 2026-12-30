//! What a session does by itself: restarts, and the look after a device that left.

use super::*;

/// Notes what one look for the device found, `None` when adb did not answer,
/// and says whether the device is gone for good.
pub(crate) fn device_gone(missing_since: &mut Option<Instant>, present: Option<bool>, now: Instant) -> bool {
    match present {
        None => false,
        Some(true) => {
            *missing_since = None;
            false
        }
        Some(false) => {
            let since = *missing_since.get_or_insert(now);
            now.saturating_duration_since(since) >= DEVICE_GONE_AFTER
        }
    }
}

impl DaemonCore {
    pub(crate) async fn handle_child_exit(&self, run_id: u64, exit_code: i32) {
        info!(run_id, exit_code, "stream process exited");
        #[cfg(windows)]
        let _transition = self.lifecycle.lock().await;
        let delay = {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id {
                return;
            }
            #[cfg(windows)]
            if inner.current_pid.is_none() {
                return;
            }
            self.settle_child_exit(&mut inner, run_id, exit_code)
        };
        #[cfg(windows)]
        if delay.is_none() {
            self.release_windows_session().await;
        } else {
            self.stop_virtual_display_if_any().await;
        }

        if let Some(delay) = delay {
            let core = self.clone();
            let ticket = self.stop_ticket();
            tokio::spawn(async move {
                sleep(delay).await;
                core.restart_run(run_id, StartReason::AutoReconnect, ticket)
                    .await;
            });
        }
    }

    /// Record the exit of the current run. Returns the delay before an
    /// automatic restart, or `None` when the session stays down.
    fn settle_child_exit(
        &self,
        inner: &mut Inner,
        run_id: u64,
        exit_code: i32,
    ) -> Option<Duration> {
        let streamed_for = inner.stream_started_at.map(|started| started.elapsed());
        let exited_while_starting = inner.state == STATE_STARTING;
        // The panel shows what follows the prefixes below as it is.
        let reported_error = inner.stream_error.take().map(|line| {
            line.strip_prefix(STREAMER_ERROR_PREFIX)
                .map(str::to_string)
                .unwrap_or(line)
        });
        self.clear_run(inner);

        if inner.state == STATE_STOPPING || inner.state == STATE_IDLE {
            inner.state = STATE_IDLE.to_string();
            info!(run_id, "stream exit ignored in stopping/idle state");
            return None;
        }
        inner.metrics.reconnects = inner.metrics.reconnects.saturating_add(1);

        // A run started by hand that never streamed is reported, not retried.
        if streamed_for.is_none() && inner.auto_restarts == 0 {
            inner.state = STATE_IDLE.to_string();
            inner.last_error = match reported_error {
                Some(error) => format!("stream start aborted (code={exit_code}): {error}"),
                None => {
                    format!("stream start aborted (code={exit_code}); waiting for explicit /start")
                }
            };
            info!(
                run_id,
                exit_code,
                exited_while_starting,
                "stream exited before STREAMING; auto-restart suppressed"
            );
            return None;
        }

        inner.last_error = match reported_error {
            Some(error) => format!("stream exited with code={exit_code}: {error}"),
            None => format!("stream exited with code={exit_code}"),
        };
        self.plan_auto_restart(inner, streamed_for)
    }

    pub(crate) fn plan_auto_restart(
        &self,
        inner: &mut Inner,
        streamed_for: Option<Duration>,
    ) -> Option<Duration> {
        inner.state = STATE_ERROR.to_string();
        let cooldown_expired = inner
            .suppress_auto_start_until
            .map(|until| Instant::now() >= until)
            .unwrap_or(true);
        if !self.auto_start || !cooldown_expired {
            return None;
        }
        if streamed_for.is_some_and(|duration| duration >= STABLE_STREAM) {
            inner.auto_restarts = 0;
        }
        if inner.auto_restarts >= MAX_AUTO_RESTARTS {
            inner.last_error = format!(
                "gave up after {MAX_AUTO_RESTARTS} automatic restarts; {}",
                inner.last_error
            );
            return None;
        }

        let delay = self
            .reconnect_backoff
            .saturating_mul(1 << inner.auto_restarts)
            .min(MAX_RESTART_BACKOFF);
        inner.auto_restarts += 1;
        inner.metrics.restart_count = inner.metrics.restart_count.saturating_add(1);
        inner.state = STATE_RECONNECTING.to_string();
        Some(delay)
    }

    /// Restart run `run_id`, unless a stop or a newer start came first.
    pub(crate) async fn restart_run(
        &self,
        run_id: u64,
        reason: StartReason,
        ticket: u64,
    ) {
        let _transition = self.lifecycle.lock().await;
        let (cfg, launch) = {
            let inner = self.inner.lock().await;
            let expected_state = if reason == StartReason::AutoReconnect {
                STATE_RECONNECTING
            } else {
                STATE_STREAMING
            };
            if inner.run_id != run_id
                || inner.state != expected_state
                || self.stop_ticket() != ticket
            {
                return;
            }
            (inner.active_config.clone(), inner.launch.clone())
        };
        match self.start_with_config(cfg, launch, reason, ticket).await {
            Ok(()) | Err(CoreError::StartCancelled) => {}
            Err(err) => {
                warn!(run_id, reason = reason.as_str(), error = %err, "restart failed");
                if reason == StartReason::AutoReconnect {
                    #[cfg(windows)]
                    self.release_windows_session().await;
                    let mut inner = self.inner.lock().await;
                    inner.state = STATE_ERROR.to_string();
                    inner.last_error = err.to_string();
                }
            }
        }
    }

    /// Look after a stream without a client: keep the way to its device open,
    /// and close the session once the device is gone for good. The reverse
    /// mappings die with the connection, so a device that was unplugged for a
    /// moment needs them again. adb is asked without holding any lock.
    pub(crate) async fn check_device(&self, now: Instant) {
        let Some(serial) = self.target_serial.as_deref() else {
            return;
        };
        let (run_id, ticket) = {
            let mut inner = self.inner.lock().await;
            let due = inner.last_device_check_at.is_none_or(|last| {
                now.saturating_duration_since(last) >= DEVICE_CHECK_INTERVAL
            });
            if !due || !inner.awaits_client() {
                return;
            }
            inner.last_device_check_at = Some(now);
            (inner.run_id, self.stop_ticket())
        };
        let present = adb::device_ready(serial).await;
        let (gone, renew) = {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id || !inner.awaits_client() {
                return;
            }
            let renew = present == Some(true) && inner.state == STATE_STREAMING;
            (device_gone(&mut inner.device_missing_since, present, now), renew)
        };
        if renew {
            self.refresh_reverse("awaiting_client", ticket).await;
        }
        if gone {
            self.close_abandoned(run_id).await;
        }
    }

    /// Close the session the way /v1/stop does, unless something happened since
    /// the last look. A transition in progress is left to decide for itself.
    async fn close_abandoned(&self, run_id: u64) {
        let Ok(_transition) = self.lifecycle.try_lock() else {
            return;
        };
        {
            let mut inner = self.inner.lock().await;
            if inner.run_id != run_id || !inner.awaits_client() {
                return;
            }
            inner.metrics.stop_count = inner.metrics.stop_count.saturating_add(1);
        }
        info!(
            run_id,
            serial = self.target_serial.as_deref().unwrap_or("-"),
            "the device is gone; closing its session"
        );
        #[cfg(windows)]
        self.stop_requests.send_modify(|count| *count += 1);
        self.tear_down(true).await;
    }

    pub(crate) async fn watchdog_tick(&self) {
        let mut failed_process = None;
        let mut refresh_reverse_ticket = None;

        {
            let mut inner = self.inner.lock().await;
            let now = Instant::now();
            let refresh_due = inner
                .last_reverse_refresh_at
                .map(|last| now.duration_since(last) >= REVERSE_REFRESH_BACKSTOP)
                .unwrap_or(true);
            let refresh_state = matches!(inner.state.as_str(), STATE_STARTING | STATE_RECONNECTING);
            if refresh_due && refresh_state {
                inner.last_reverse_refresh_at = Some(now);
                refresh_reverse_ticket = Some(self.stop_ticket());
            }

            if let Some(process) = inner.stream_process() {
                let timed_out = inner.state == STATE_STARTING && inner.run_started_at.is_some_and(|at| {
                    now.duration_since(at) > self.start_timeout
                });
                let stream_error = timed_out.then(|| {
                    format!("No picture arrived within {} seconds.", self.start_timeout.as_secs())
                });
                #[cfg(windows)]
                let stream_error = match &inner.display_runtime {
                    Some(display_backends::RuntimeHandle::WindowsVirtualMonitor(monitor))
                        if inner.is_live() && !monitor.is_alive() => {
                            Some("The WayBeam virtual display was disconnected.".to_string())
                        }
                    _ => stream_error,
                };
                if let Some(reason) = stream_error {
                    inner.state = STATE_ERROR.to_string();
                    // Report the stall as the reason for the streamer's exit.
                    inner.stream_error = Some(format!("{STREAMER_ERROR_PREFIX}{reason}"));
                    inner.last_error = reason;
                    inner.metrics.drops = inner.metrics.drops.saturating_add(1);
                    failed_process = Some(process);
                }
            }
        }

        if let Some(ticket) = refresh_reverse_ticket {
            self.refresh_reverse("watchdog_backstop", ticket).await;
        }

        if let Some(process) = failed_process {
            warn!(pid = process.pid, "watchdog terminating failed stream process");
            process.terminate().await;
        }

        self.check_device(Instant::now()).await;
    }
}
