package com.wbeam.hud;

import org.json.JSONObject;

/** The numbers behind the bar over the live picture. */
public final class LiveStats {
    /** The player reports once a second while frames arrive and not at all in between. */
    static final long STALE_MS = 2_500L;

    private static final class Sample {
        final double fps;
        final long bytesPerSec;
        final long atMs;

        Sample(double fps, long bytesPerSec, long atMs) {
            this.fps = fps;
            this.bytesPerSec = bytesPerSec;
            this.atMs = atMs;
        }
    }

    /** Written by the player thread, read by the UI thread. */
    private volatile Sample sample;
    private double latencyMs = Double.NaN;

    public void onPlayerSample(double presentFps, long bytesPerSec, long nowMs) {
        sample = new Sample(presentFps, bytesPerSec, nowMs);
    }

    /** @param metrics the daemon's metrics, or null when a poll carried none */
    public void onHostMetrics(JSONObject metrics) {
        if (metrics == null) {
            return;
        }
        JSONObject kpi = metrics.optJSONObject("kpi");
        latencyMs = kpi != null && kpi.optBoolean("e2e_latency_available", false)
                ? kpi.optDouble("e2e_latency_ms_p95", Double.NaN)
                : Double.NaN;
    }

    public void reset() {
        sample = null;
        latencyMs = Double.NaN;
    }

    public int fps(long nowMs) {
        Sample current = fresh(nowMs);
        return current == null ? 0 : (int) Math.round(current.fps);
    }

    public double mbps(long nowMs) {
        Sample current = fresh(nowMs);
        return current == null ? 0.0 : current.bytesPerSec * 8.0 / 1_000_000.0;
    }

    /** End-to-end latency in milliseconds, -1 when it is not measured. */
    public int latencyMs() {
        return latencyMs > 0.0 && latencyMs < 60_000.0 ? (int) Math.round(latencyMs) : -1;
    }

    private Sample fresh(long nowMs) {
        Sample current = sample;
        return current != null && nowMs - current.atMs <= STALE_MS ? current : null;
    }
}
