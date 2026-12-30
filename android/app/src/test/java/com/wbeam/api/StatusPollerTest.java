package com.wbeam.api;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class StatusPollerTest {
    @Test public void aComputerThatWasNotFoundIsAskedAgainWithinASecond() {
        assertTrue(StatusPoller.delayMs(false, false, "DISCONNECTED", 0) <= 1_000L);
    }

    @Test public void aStartIsFollowedCloselyAtFirst() {
        long[] delays = new long[6];
        for (int i = 0; i < delays.length; i++) {
            delays[i] = StatusPoller.delayMs(true, false, "STARTING", i);
        }
        assertEquals("[200, 400, 800, 1600, 2000, 2000]", java.util.Arrays.toString(delays));
    }
}
