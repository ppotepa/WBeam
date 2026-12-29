package com.wbeam.api;

import org.junit.Test;

import static org.junit.Assert.*;

public class OfflineDeciderTest {
    private static final long NEVER = Long.MAX_VALUE;

    private final OfflineDecider decider = new OfflineDecider();

    @Test public void oneOrTwoFailedPollsAreIgnored() {
        assertFalse(decider.onStatusFailed(true, NEVER));
        assertTrue(decider.isFailing());
        assertFalse(decider.onStatusFailed(true, NEVER));
        assertTrue(decider.onStatusFailed(true, NEVER));
    }

    @Test public void failuresMustBeConsecutive() {
        for (int i = 0; i < 20; i++) {
            assertFalse(decider.onStatusFailed(true, NEVER));
            assertFalse(decider.onStatusFailed(true, NEVER));
            decider.onStatusReceived();
            assertFalse(decider.isFailing());
        }
    }

    @Test public void movingPictureOutweighsAnyNumberOfFailures() {
        for (int i = 0; i < 100; i++) {
            assertFalse(decider.onStatusFailed(true, 40L));
        }
        assertFalse(decider.onStatusFailed(true, OfflineDecider.MIN_PICTURE_SILENCE_MS - 1L));
        assertTrue(decider.onStatusFailed(true, OfflineDecider.MIN_PICTURE_SILENCE_MS));
    }

    @Test public void computerThatWasNeverReachedIsReportedAtOnce() {
        assertTrue(decider.onStatusFailed(false, NEVER));
    }
}
