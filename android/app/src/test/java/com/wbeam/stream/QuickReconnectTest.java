package com.wbeam.stream;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class QuickReconnectTest {
    private final QuickReconnect quick = new QuickReconnect();

    @Test public void aClosedConnectionRightAfterATurnIsMadeAgainAtOnceAFewTimes() {
        quick.onView(2560, 1600, 1_000);
        quick.onView(1600, 2560, 20_000);
        for (int i = 0; i < QuickReconnect.MAX_IN_A_ROW; i++) {
            assertTrue(quick.take(21_000 + i));
        }
        assertFalse("then the usual pause", quick.take(21_100));
    }

    @Test public void aConnectionLostWithoutANewSizeWaitsAsUsual() {
        assertFalse(quick.take(100_000));
        quick.onView(2560, 1600, 1_000);
        // The same size again, as at the start of each connection, is no news.
        quick.onView(2560, 1600, 100_000);
        assertFalse(quick.take(100_000));
    }
}
