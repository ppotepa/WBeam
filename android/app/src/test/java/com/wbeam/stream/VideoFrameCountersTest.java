package com.wbeam.stream;

import org.junit.Test;

import static org.junit.Assert.assertEquals;

public class VideoFrameCountersTest {
    @Test public void receivedDecodedAndPresentedFramesAreIndependent() {
        VideoFrameCounters frames = new VideoFrameCounters(true);
        for (int i = 0; i < 8; i++) frames.onReceived();
        frames.onOutput(4, 2);
        frames.onSurfaceRendered();
        frames.onSurfaceRendered();
        VideoFrameCounters.Window window = frames.takeWindow();
        assertEquals(8, window.received);
        assertEquals(6, window.decoded);
        assertEquals(2, window.presented);
    }

    @Test public void delayedCallbacksCannotInflateEarlierSamplesOrCrossConnections() {
        VideoFrameCounters first = new VideoFrameCounters(true);
        first.onOutput(2, 0);
        assertEquals(0, first.takeWindow().presented);
        first.onSurfaceRendered();
        VideoFrameCounters.Window next = first.takeWindow();
        assertEquals(0, next.decoded);
        assertEquals(1, next.presented);
        VideoFrameCounters second = new VideoFrameCounters(true);
        first.onSurfaceRendered();
        assertEquals(0, second.takeWindow().presented);
        assertEquals(1, first.takeWindow().presented);
        assertEquals(0, first.takeWindow().presented);
    }

    @Test public void legacyCodecsCountOnlySubmissionsAndNeverDoubleCountCallbacks() {
        VideoFrameCounters frames = new VideoFrameCounters(false);
        frames.onOutput(3, 1);
        frames.onSurfaceRendered();
        VideoFrameCounters.Window window = frames.takeWindow();
        assertEquals(4, window.decoded);
        assertEquals(3, window.presented);
        assertEquals(0, frames.takeWindow().presented);
    }
}
