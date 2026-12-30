package com.wbeam.stream;

import org.junit.Test;

import static com.wbeam.stream.NoPresentWatchdog.Step.NONE;
import static com.wbeam.stream.NoPresentWatchdog.Step.RECONNECT;
import static org.junit.Assert.*;

public class NoPresentWatchdogTest {
    private static final long FLUSH_MS = 1_500L;
    private static final long AFTER_FLUSH_MS = 3_000L;
    private static final long FIRST_PICTURE_MS = 5_000L;

    private final NoPresentWatchdog watchdog = new NoPresentWatchdog(FLUSH_MS, AFTER_FLUSH_MS, FIRST_PICTURE_MS, 12);

    @Test public void scaleUpdatesContinueAcrossOneSecondWindows() {
        for (int i = 1; i <= 136; i++) {
            watchdog.onFrameQueued(i * 16L);
            watchdog.onFramePresented();
            int samples = ((i - 1) % 60) + 1;
            // The first 64th frame has only four timing samples in the new window.
            assertEquals(i == 69 || i == 133, watchdog.scaleUpdateDue(samples));
        }
    }

    @Test public void stillScreenNeverCountsAsAStall() {
        watchdog.onFrameQueued(0L);
        assertTrue(watchdog.onFramePresented());
        for (long now = 0L; now <= 3_600_000L; now += 50L) {
            assertEquals(NONE, watchdog.check(now));
        }
        assertTrue(watchdog.isShowing());
    }

    @Test public void firstFrameAfterALongStillPhaseGetsTheFullWait() {
        watchdog.onFrameQueued(0L);
        watchdog.onFramePresented();
        watchdog.onFrameQueued(600_000L);
        assertEquals(0L, watchdog.waitedMs(600_000L));
        assertEquals(NONE, watchdog.check(600_000L));
        assertEquals(NONE, watchdog.check(600_000L + FLUSH_MS - 1L));
    }

    @Test public void decoderThatHoldsItsLastFrameIsHealthyWhileThePictureIsVisible() {
        watchdog.onFrameQueued(0L);
        watchdog.onFramePresented();
        watchdog.onFrameQueued(10L); // stays in the decoder until more input arrives
        assertEquals(NONE, watchdog.check(120_000L));
        watchdog.onFrameQueued(120_000L);
        assertEquals(NONE, watchdog.check(120_001L));
        assertFalse(watchdog.onFramePresented());
        assertEquals(NONE, watchdog.check(240_000L));
    }

    @Test public void slowKeepaliveFramesDoNotAddUp() {
        for (long now = 0L; now < 600_000L; now += 2_000L) {
            watchdog.onFrameQueued(now);
            assertEquals(NONE, watchdog.check(now + 30L));
            watchdog.onFramePresented();
        }
    }

    @Test public void stalledDecoderIsFlushedOnceAndThenReconnected() {
        watchdog.onFrameQueued(0L);
        watchdog.onFramePresented();
        for (int i = 0; i < 12; i++) watchdog.onFrameQueued(1_000L + i * 16L);
        assertEquals(NONE, watchdog.check(1_000L + FLUSH_MS - 1L));
        assertEquals(NoPresentWatchdog.Step.FLUSH, watchdog.check(1_000L + FLUSH_MS));
        assertFalse(watchdog.hasFlushed());
        watchdog.onFlushed(2_500L);
        assertTrue(watchdog.hasFlushed());
        assertFalse(watchdog.isShowing());
        assertEquals(NONE, watchdog.check(2_500L + AFTER_FLUSH_MS - 1L));
        assertEquals(RECONNECT, watchdog.check(2_500L + AFTER_FLUSH_MS));
    }

    @Test public void pictureAfterAFlushClearsTheStall() {
        for (int i = 0; i < 12; i++) watchdog.onFrameQueued(i * 16L);
        assertEquals(NoPresentWatchdog.Step.FLUSH, watchdog.check(FLUSH_MS));
        watchdog.onFlushed(FLUSH_MS);
        watchdog.onFrameQueued(2_000L);
        assertTrue(watchdog.onFramePresented());
        assertEquals(NONE, watchdog.check(60_000L));
    }

    @Test public void missingFirstPictureReconnectsEvenWithFewFrames() {
        assertEquals(NONE, watchdog.check(60_000L));
        watchdog.onFrameQueued(60_000L);
        assertEquals(NONE, watchdog.check(60_000L + FIRST_PICTURE_MS - 1L));
        assertEquals(RECONNECT, watchdog.check(60_000L + FIRST_PICTURE_MS));
    }

    @Test public void streamWithoutAKeyframeReconnects() {
        for (long now = 0L; now < FIRST_PICTURE_MS; now += 16L) {
            watchdog.onFrameUnusable(now);
            assertEquals(NONE, watchdog.check(now));
        }
        assertEquals(0, watchdog.queuedFrames());
        assertEquals(RECONNECT, watchdog.check(FIRST_PICTURE_MS));
    }

    @Test public void slowDevicesGetProportionallyMoreTime() {
        watchdog.setScale(2.0);
        for (int i = 0; i < 12; i++) watchdog.onFrameQueued(0L);
        assertEquals(NONE, watchdog.check(2L * FLUSH_MS - 1L));
        assertEquals(NoPresentWatchdog.Step.FLUSH, watchdog.check(2L * FLUSH_MS));
        watchdog.setScale(0.1);
        assertEquals(NONE, watchdog.check(FLUSH_MS - 1L));
    }
}
