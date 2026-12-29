package com.wbeam.startup;

import org.junit.Test;

import static org.junit.Assert.*;

public class HostErrorTrackerTest {
    private static final String OLD = "encoder failed";

    private final HostErrorTracker tracker = new HostErrorTracker();

    @Test public void oldErrorOfAnIdleSessionIsNotShown() {
        assertNull(tracker.update("IDLE", OLD));
        assertNull(tracker.update("IDLE", OLD));
    }

    @Test public void normalStopIsNotAnError() {
        tracker.update("STREAMING", OLD);
        assertNull(tracker.update("IDLE", OLD));
        tracker.update("STARTING", "");
        tracker.update("STOPPING", OLD);
        assertNull(tracker.update("IDLE", OLD));
    }

    @Test public void failedStartIsShownUntilTheNextOne() {
        tracker.update("IDLE", "");
        tracker.update("STARTING", "");
        assertEquals("Encoder failed.", tracker.update("IDLE", OLD));
        assertEquals("Encoder failed.", tracker.update("IDLE", OLD));
        assertNull(tracker.update("STARTING", ""));
        assertNull(tracker.update("STREAMING", ""));
    }

    @Test public void startThatFailedBetweenTwoPollsIsShown() {
        tracker.update("IDLE", "");
        assertEquals("Stream port 5000 is busy.", tracker.update("IDLE", "stream port 5000 is busy"));
    }

    @Test public void abortedStartIsShownEvenOnTheFirstLook() {
        assertEquals("", tracker.update("IDLE", "stream start aborted (code=1); waiting for explicit /start"));
    }

    @Test public void errorStateIsAlwaysAnError() {
        assertEquals("", tracker.update("ERROR", ""));
        assertEquals("", tracker.update("ERROR", "adaptive down L1 (x)"));
        assertEquals("Encoder failed.", tracker.update("ERROR", OLD));
        assertEquals("Encoder failed.", tracker.update("IDLE", OLD));
    }

    @Test public void clientDisconnectAfterAStopIsNotAnError() {
        tracker.update("IDLE", "");
        assertNull(tracker.update("IDLE", "{\"event\":\"client_disconnected\"}"));
    }

    @Test public void resetForgetsThePreviousSession() {
        tracker.update("STARTING", "");
        tracker.reset();
        assertNull(tracker.update("IDLE", OLD));
    }
}
