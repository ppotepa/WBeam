package com.wbeam.ui;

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

    @Test public void resetForgetsThePreviousSession() {
        stats.onPlayerSample(60.0, 1_500_000L, 1_000L);
        stats.reset();
        assertEquals(0, stats.fps(1_000L));
    }

    @Test public void aStillScreenShowsNoRate() {
        LiveStats stats = new LiveStats();
        stats.onPlayerSample(1.0, 9_000L, 0L);
        assertFalse(stats.hasRate(100L));
        stats.onPlayerSample(30.0, 500_000L, 1_000L);
        assertTrue(stats.hasRate(1_100L));
    }
}
