package com.wbeam.ui;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

/** What playback assumes about the stream until the computer says otherwise. */
public class StreamConfigResolverTest {
    @Test public void aDeviceExpectsFullHdAtSixty() {
        assertExpects(StreamConfigResolver.resolve(false), 1920, 1080, 60, 25);
    }

    @Test public void anOldDeviceExpectsLess() {
        assertExpects(StreamConfigResolver.resolve(true), 640, 360, 24, 2);
    }

    private static void assertExpects(
            StreamConfigResolver.Resolved actual, int width, int height, int fps, int bitrateMbps) {
        assertEquals(width, actual.width);
        assertEquals(height, actual.height);
        assertEquals(fps, actual.fps);
        assertEquals(bitrateMbps, actual.bitrateMbps);
    }
}
