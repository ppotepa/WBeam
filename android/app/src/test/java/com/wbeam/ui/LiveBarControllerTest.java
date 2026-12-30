package com.wbeam.ui;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class LiveBarControllerTest {
    @Test public void theBarClosesByItselfAfterItsTime() {
        assertFalse(LiveBarController.expired(4_999, 5_000, false, false));
        assertTrue(LiveBarController.expired(5_000, 5_000, false, false));
    }

    @Test public void itStaysWhileAScreenReaderIsOnOrTheStreamIsBeingStopped() {
        assertFalse(LiveBarController.expired(60_000, 5_000, false, true));
        assertFalse(LiveBarController.expired(60_000, 5_000, true, false));
    }
}
