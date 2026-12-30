//! The reports of the client, the metrics, and the data rate that follows them.

use super::*;
use infra::sockets::waiting_bytes;

/// The rates that connections carried, by device and whether it is Wi-Fi. The
/// next run of a device starts there while the service lives, so that a slow
/// connection does not get the full rate again.
static CARRIED: std::sync::Mutex<BTreeMap<(Option<String>, bool), u32>> =
    std::sync::Mutex::new(BTreeMap::new());

impl DaemonCore {
    fn remember_rate(&self, rate: &RateControl) {
        if let Some(kbps) = rate.worked() {
            let mut carried = CARRIED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            carried.insert((self.target_serial.clone(), rate.wifi), kbps);
        }
    }

    pub(crate) fn carried_rate(&self, wifi: bool) -> Option<u32> {
        let carried = CARRIED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        carried.get(&(self.target_serial.clone(), wifi)).copied()
    }

    pub async fn metrics(&self) -> MetricsResponse {
        let inner = self.inner.lock().await;
        let mut metrics = inner.metrics.clone();

        let stream_uptime = if let Some(started) = inner.stream_started_at {
            started.elapsed().as_secs()
        } else {
            0
        };

        metrics.stream_uptime_sec = stream_uptime;
        metrics.client_connected = inner.client_connected;
        metrics.kpi.target_fps = inner.active_config.fps;

        if stream_uptime > 0 {
            let fps = u64::from(inner.active_config.fps);
            if metrics.latest_client_metrics.is_none() && metrics.frame_in == 0 {
                metrics.frame_in = fps.saturating_mul(stream_uptime);
                metrics.frame_counts_estimated = true;
            }
            if metrics.latest_client_metrics.is_none() && metrics.frame_out == 0 {
                metrics.frame_out = fps.saturating_mul(stream_uptime);
                metrics.frame_counts_estimated = true;
            }
            if metrics.latest_client_metrics.is_none() && metrics.bitrate_actual_bps == 0 {
                metrics.bitrate_actual_bps = u64::from(inner.active_config.bitrate_kbps) * 1000;
                metrics.bitrate_estimated = true;
            }
        } else {
            metrics.bitrate_actual_bps = 0;
            metrics.bitrate_estimated = false;
        }

        MetricsResponse {
            base: self.base_from_inner(&inner),
            ok: true,
            metrics,
        }
    }

    fn log_client_metrics(client: &ClientMetricsRequest) {
        debug!(
            "client-metrics trace_id={} recv={:.1}fps decode={:.1}fps present={:.1}fps recv≈{:.2}Mb/s decode_p95={:.1}ms",
            client
                .trace_id
                .map(|t| format!("{:#018x}", t))
                .unwrap_or_else(|| "-".to_string()),
            client.recv_fps,
            client.decode_fps,
            client.present_fps,
            (client.recv_bps as f64 * 8.0) / 1_000_000.0,
            client.decode_time_ms_p95,
        );
    }

    fn fill_client_timestamp(client: &mut ClientMetricsRequest) {
        if client.timestamp_ms != 0 {
            return;
        }
        client.timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
    }

    fn can_adapt(inner: &Inner) -> bool {
        inner.state == STATE_STREAMING
            && inner.current_pid.is_some()
            && inner
                .stream_started_at
                .map(|started| started.elapsed() >= Duration::from_secs(8))
                .unwrap_or(false)
    }

    pub(crate) fn update_client_kpis(inner: &mut Inner, client: &ClientMetricsRequest) {
        inner.metrics.latest_client_metrics = Some(client.clone());
        // The latency is the streamer's to tell.
        let latency = inner.metrics.kpi.clone();
        inner.metrics.kpi = KpiSnapshot {
            target_fps: inner.active_config.fps,
            recv_fps: client.recv_fps,
            decode_fps: client.decode_fps,
            present_fps: client.present_fps,
            frametime_ms_p95: client.frametime_ms_p95,
            e2e_latency_available: latency.e2e_latency_available,
            e2e_latency_ms_p50: latency.e2e_latency_ms_p50,
            e2e_latency_ms_p95: latency.e2e_latency_ms_p95,
            decode_time_ms_p95: client.decode_time_ms_p95,
            render_time_ms_p95: client.render_time_ms_p95,
        };
        if let Some(started) = inner.stream_started_at {
            let elapsed = started.elapsed().as_secs_f64().max(1.0);
            inner.metrics.frame_in = (client.recv_fps * elapsed) as u64;
            inner.metrics.frame_out = (client.present_fps * elapsed) as u64;
            inner.metrics.frame_counts_estimated = true;
            inner.metrics.drops = client.dropped_frames.saturating_add(client.too_late_frames);
        }
        inner.metrics.bitrate_actual_bps = client.recv_bps.saturating_mul(8);
        inner.metrics.bitrate_estimated = false;
    }

    fn decode_starved_with_traffic(client: &ClientMetricsRequest) -> bool {
        client.recv_bps > 150_000 && client.recv_fps <= 0.5 && client.present_fps <= 0.5
    }

    fn update_decode_starvation(
        inner: &mut Inner,
        client: &ClientMetricsRequest,
        previous_client: Option<&ClientMetricsRequest>,
    ) {
        let decode_starved_with_traffic =
            inner.state == STATE_STREAMING && Self::decode_starved_with_traffic(client);
        let prev_decode_starved = previous_client
            .map(Self::decode_starved_with_traffic)
            .unwrap_or(false);
        if !decode_starved_with_traffic || prev_decode_starved {
            return;
        }

        warn!(
            run_id = inner.run_id,
            recv_bps = client.recv_bps,
            recv_fps = client.recv_fps,
            decode_fps = client.decode_fps,
            present_fps = client.present_fps,
            "client has transport traffic but decoder/presenter output is stalled"
        );
    }

    fn append_client_telemetry(inner: &mut Inner, client: &ClientMetricsRequest) {
        let telemetry_run_id = inner.run_id;
        if let Some(ref mut file) = inner.telemetry_file {
            let mut rec = serde_json::to_value(client).unwrap_or_default();
            if let serde_json::Value::Object(ref mut map) = rec {
                map.insert(
                    "run_id".to_string(),
                    serde_json::Value::from(telemetry_run_id),
                );
            }
            let _ = writeln!(file, "{rec}");
        }
    }

    fn update_no_present_streak(inner: &mut Inner, client: &ClientMetricsRequest) {
        let no_present_stream = inner.state == STATE_STREAMING
            && inner.current_pid.is_some()
            && client.recv_fps >= NO_PRESENT_MIN_RECV_FPS
            && client.present_fps <= NO_PRESENT_MAX_PRESENT_FPS;
        if no_present_stream {
            inner.no_present_streak = inner.no_present_streak.saturating_add(1);
        } else {
            inner.no_present_streak = 0;
        }
    }

    fn maybe_schedule_no_present_restart(
        inner: &mut Inner,
        client: &ClientMetricsRequest,
        now: Instant,
    ) -> bool {
        let restart_ready = inner
            .last_no_present_recovery_at
            .map(|t| now.duration_since(t) >= NO_PRESENT_RESTART_COOLDOWN)
            .unwrap_or(true)
            && inner
                .run_started_at
                .map(|t| now.duration_since(t) >= METRICS_RESTART_MIN_RUN)
                .unwrap_or(true);
        if !restart_ready || inner.no_present_streak < NO_PRESENT_RESTART_STREAK_REQUIRED {
            return false;
        }

        inner.no_present_streak = 0;
        inner.last_no_present_recovery_at = Some(now);
        inner.metrics.restart_count = inner.metrics.restart_count.saturating_add(1);
        inner.metrics.adaptive_action = "recover-restart".to_string();
        inner.metrics.adaptive_reason = format!(
            "present_fps={:.1} recv_fps={:.1} q={}/{}/{}",
            client.present_fps,
            client.recv_fps,
            client.transport_queue_depth,
            client.decode_queue_depth,
            client.render_queue_depth
        );
        warn!(
            "triggering no-present recovery restart run_id={} reason={}",
            inner.run_id, inner.metrics.adaptive_reason
        );
        true
    }

    /// Let the rate of an "Automatic" stream follow one report.
    fn adapt(
        inner: &mut Inner,
        client: &ClientMetricsRequest,
        previous: Option<&ClientMetricsRequest>,
        now: Instant,
        waiting: u64,
    ) {
        // The device counts its late frames from the start of its player.
        let late = previous.map_or(0, |previous| {
            client.too_late_frames.saturating_sub(previous.too_late_frames)
        });
        // The streamer measures every second while frames are shown; each
        // measurement counts once.
        let latency = inner
            .latency_at
            .take()
            .filter(|at| now.saturating_duration_since(*at) < Duration::from_secs(2))
            .map(|_| inner.metrics.kpi.e2e_latency_ms_p95);
        let drops = inner.metrics.transport_runtime.queue_drops;
        let Some(rate) = inner.rate.as_mut() else {
            inner.metrics.adaptive_action = "fixed".to_string();
            return;
        };
        let before = rate.rate();
        let queued = rate.queued(now);
        let (problem, reason) = congestion(client, late, drops, latency, waiting, before, queued).unzip();
        let changed = rate.report(problem, client, now);
        inner.metrics.adaptive_level = rate.level();
        let metrics = &mut inner.metrics;
        let events = match problem {
            Some(_) => &mut metrics.backpressure_high_events,
            None => &mut metrics.backpressure_recover_events,
        };
        *events = events.saturating_add(1);
        let Some(kbps) = changed else {
            metrics.adaptive_action = "hold".to_string();
            return;
        };
        let action = if kbps < before { "degrade" } else { "recover" };
        metrics.adaptive_action = action.to_string();
        metrics.adaptive_reason = match reason {
            Some(reason) if kbps < before => reason,
            Some(reason) => format!("a lower rate did not help: {reason}"),
            None if kbps < before => "the delay rose after a step up".to_string(),
            None => "no problem for a while".to_string(),
        };
        metrics.adaptive_events = metrics.adaptive_events.saturating_add(1);
        info!(run_id = inner.run_id, kbps, action, reason = %metrics.adaptive_reason, "data rate changed");
        inner.send_rate(kbps);
    }

    pub(crate) fn adaptive_action(inner: &Inner) -> String {
        format!(
            "{}:L{}",
            inner.metrics.adaptive_action, inner.metrics.adaptive_level
        )
    }

    pub async fn ingest_client_metrics(
        &self,
        mut client: ClientMetricsRequest,
    ) -> Result<ClientMetricsResponse, CoreError> {
        client.normalize_timing_measurements();
        let waiting = waiting_bytes(self.stream_port);
        Self::log_client_metrics(&client);
        Self::fill_client_timestamp(&mut client);

        let restart;
        let run_id;
        let action;
        let base;
        {
            let mut inner = self.inner.lock().await;
            if inner.state != STATE_STREAMING {
                // Without a stream this can only be a late report about an
                // earlier run; it must not pass for the first one of the next.
                return Ok(ClientMetricsResponse {
                    base: self.base_from_inner(&inner),
                    ok: true,
                    action: "ignored:not-streaming".to_string(),
                });
            }
            run_id = inner.run_id;
            let now = Instant::now();
            let can_adapt = Self::can_adapt(&inner);
            let previous_client = inner.metrics.latest_client_metrics.clone();

            Self::update_client_kpis(&mut inner, &client);
            Self::update_decode_starvation(&mut inner, &client, previous_client.as_ref());
            Self::append_client_telemetry(&mut inner, &client);
            Self::update_no_present_streak(&mut inner, &client);

            restart = Self::maybe_schedule_no_present_restart(&mut inner, &client, now);
            if !restart {
                if can_adapt {
                    Self::adapt(&mut inner, &client, previous_client.as_ref(), now, waiting);
                    if let Some(rate) = &inner.rate {
                        self.remember_rate(rate);
                    }
                } else {
                    inner.metrics.adaptive_action = "hold-warmup".to_string();
                }
            }

            action = Self::adaptive_action(&inner);
            base = self.base_from_inner(&inner);
        }

        if restart {
            let core = self.clone();
            let ticket = self.stop_ticket();
            tokio::spawn(async move {
                core.restart_run(run_id, StartReason::NoPicture, ticket).await;
            });
        }

        Ok(ClientMetricsResponse {
            base,
            ok: true,
            action,
        })
    }
}
