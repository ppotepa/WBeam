package com.wbeam.api;

import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

public class SessionStoreTest {
    private static final String KEY = "00112233445566778899aabbccddeeff";
    private static final String WIRELESS_SERIAL = "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp";

    @Rule
    public final TemporaryFolder folder = new TemporaryFolder();

    private final SessionIdentity builtIn = SessionIdentity.builtIn("", 5000);

    private SessionIdentity reopened() {
        return SessionStore.restore(folder.getRoot(), builtIn);
    }

    private void file(String content) throws IOException {
        try (FileOutputStream out = new FileOutputStream(new File(folder.getRoot(), "touch-key"))) {
            out.write(content.getBytes("US-ASCII"));
        }
    }

    @Test public void theSessionOutlivesTheAppWithItsKey() {
        SessionStore.write(folder.getRoot(), SessionIdentity.fromLaunch(WIRELESS_SERIAL, 5004, KEY));
        SessionIdentity restored = reopened();
        assertEquals(WIRELESS_SERIAL, restored.getSerial());
        assertEquals(5004, restored.getStreamPort());
        assertEquals(KEY, restored.getTouchKey());
        assertTrue(restored.isFromLaunch());
    }

    @Test public void aLaunchWithoutAKeyDropsTheOldOne() {
        SessionStore.write(folder.getRoot(), SessionIdentity.fromLaunch("TESTPAD1", 5002, KEY));
        SessionStore.write(folder.getRoot(), SessionIdentity.fromLaunch("TESTPAD2", 5003, null));
        SessionIdentity restored = reopened();
        assertEquals("TESTPAD2", restored.getSerial());
        assertEquals(5003, restored.getStreamPort());
        assertEquals("", restored.getTouchKey());
    }

    @Test public void nothingStoredLeavesTheSessionAlone() {
        assertTrue(reopened().sameSession(builtIn));
        assertEquals("", reopened().getTouchKey());
    }

    @Test public void aFileFromAnOlderVersionStillGivesItsKey() throws IOException {
        file(KEY);
        assertTrue(reopened().sameSession(builtIn));
        assertEquals(KEY, reopened().getTouchKey());
    }

    @Test public void aBrokenFileIsIgnored() throws IOException {
        for (String content : new String[]{
                "", "\n\n\n", "TESTPAD1\n", "TESTPAD1\nabc\n" + KEY, "TESTPAD1\n99999999999999\n",
                "a&b\n5002\n" + KEY, "TESTPAD1\n0\n" + KEY, "\u0000\u0001\u0002"}) {
            file(content);
            assertTrue(content, reopened().sameSession(builtIn));
            assertEquals(content, "", reopened().getTouchKey());
        }
    }
}
