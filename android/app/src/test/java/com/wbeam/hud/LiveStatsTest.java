package com.wbeam.hud;

import org.json.JSONObject;
import org.junit.Test;

import static org.junit.Assert.*;

public class LiveStatsTest {
    private final LiveStats stats = new LiveStats();

    @Test public void convertsBytesPerSecondToMegabits() {
        stats.onPlayerSample(59.6, 1_500_000L, 1_000L);
        assertEquals(60, stats.fps(1_000L));
        assertEquals(12.0, stats.mbps(1_000L), 1e-9);
    }

    @Test public void oldNumbersAreNotShownForAStillScreen() {
        stats.onPlayerSample(60.0, 1_500_000L, 1_000L);
        assertEquals(60, stats.fps(1_000L + LiveStats.STALE_MS));
        assertEquals(0, stats.fps(1_001L + LiveStats.STALE_MS));
        assertEquals(0.0, stats.mbps(1_001L + LiveStats.STALE_MS), 0.0);
    }

    @Test public void latencyIsShownOnlyWhenTheHostMeasuresIt() throws Exception {
        assertEquals(-1, stats.latencyMs());
        stats.onHostMetrics(new JSONObject("{\"kpi\":{\"e2e_latency_ms_p95\":35.4}}"));
        assertEquals(-1, stats.latencyMs());
        stats.onHostMetrics(new JSONObject(
                "{\"kpi\":{\"e2e_latency_available\":true,\"e2e_latency_ms_p95\":35.4}}"));
        assertEquals(35, stats.latencyMs());
        stats.onHostMetrics(null);
        assertEquals(35, stats.latencyMs());
        stats.onHostMetrics(new JSONObject("{}"));
        assertEquals(-1, stats.latencyMs());
    }

    @Test public void resetForgetsThePreviousSession() {
        stats.onPlayerSample(60.0, 1_500_000L, 1_000L);
        stats.reset();
        assertEquals(0, stats.fps(1_000L));
    }
}
