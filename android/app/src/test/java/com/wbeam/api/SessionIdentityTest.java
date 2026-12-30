package com.wbeam.api;

import com.wbeam.BuildConfig;

import org.junit.Test;

import okhttp3.HttpUrl;

import static org.junit.Assert.*;

public class SessionIdentityTest {
    private static final String WIRELESS_SERIAL = "adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp";

    @Test public void wirelessSerialSurvivesTheTripThroughTheRequestUrl() {
        SessionIdentity identity = SessionIdentity.fromLaunch(WIRELESS_SERIAL, 5003, null);
        assertNotNull(identity);
        assertEquals("/status?stream_port=5003&serial=adb-TESTPAD1-aB3dE9%20%282%29._adb-tls-connect._tcp",
                identity.appendTo("/status"));
        HttpUrl url = HttpUrl.parse("http://127.0.0.1:5001" + identity.appendTo("/status"));
        assertEquals(WIRELESS_SERIAL, url.queryParameter("serial"));
        assertEquals("5003", url.queryParameter("stream_port"));
    }

    @Test public void commonSerialFormsAreAccepted() {
        for (String serial : new String[]{"TESTPAD1", "emulator-5554", "192.168.1.20:41235", "[fe80::1%wlan0]:5555"}) {
            assertNotNull(serial, SessionIdentity.fromLaunch(serial, 5002, null));
        }
        assertEquals("TESTPAD1", SessionIdentity.fromLaunch("  TESTPAD1 ", 5002, null).getSerial());
    }

    @Test public void hostileOrBrokenSerialsAreRefused() {
        StringBuilder longest = new StringBuilder();
        while (longest.length() < SessionIdentity.MAX_SERIAL_LENGTH) longest.append('a');
        assertNotNull(SessionIdentity.fromLaunch(longest.toString(), 5002, null));
        assertNull(SessionIdentity.fromLaunch(longest.append('a').toString(), 5002, null));
        for (String serial : new String[]{null, "", "   ", "a&stream_port=1", "a#b", "a/b", "a?b=c", "a\nb",
                "a\u0000b", "http://evil", "@evil.example", "za\u017c"}) {
            assertNull(String.valueOf(serial), SessionIdentity.fromLaunch(serial, 5002, null));
        }
    }

    @Test public void portMustBeInRangeAndAHalfValidPairIsRefused() {
        assertNotNull(SessionIdentity.fromLaunch("A1", 1, null));
        assertNotNull(SessionIdentity.fromLaunch("A1", 65535, null));
        for (int port : new int[]{Integer.MIN_VALUE, -1, 0, 65536, Integer.MAX_VALUE}) {
            assertNull(SessionIdentity.fromLaunch("A1", port, null));
        }
    }

    @Test public void extrasCannotChangeTheHostAddress() {
        SessionIdentity identity = SessionIdentity.fromLaunch("192.168.1.20:41235", 5002, null);
        HttpUrl url = HttpUrl.parse("http://127.0.0.1:5001" + identity.appendTo("/start"));
        assertEquals("127.0.0.1", url.host());
        assertEquals(5001, url.port());
        assertEquals("/start", url.encodedPath());
    }

    @Test public void builtInIdentityKeepsTheOldQueryAndSocketPort() {
        SessionIdentity none = SessionIdentity.builtIn(null, 5000);
        assertEquals("/status?stream_port=5000", none.appendTo("/status"));
        SessionIdentity cable = SessionIdentity.builtIn(" TESTPAD1 ", 5003);
        assertEquals("/v1/speedtest?mb=1&stream_port=5003&serial=TESTPAD1", cable.appendTo("/v1/speedtest?mb=1"));
        assertEquals(5003, cable.streamSocketPort(true));
        assertEquals(5003, cable.streamSocketPort(false));
    }

    @Test public void launchIdentityUsesTheMappedDevicePortOnlyThroughAdbReverse() {
        boolean preview = "com.wbeam.winegui".equals(BuildConfig.APPLICATION_ID);
        int hostPort = preview ? 25004 : 5004;
        SessionIdentity identity = SessionIdentity.fromLaunch(WIRELESS_SERIAL, hostPort, null);
        assertEquals(preview ? 15000 : 5000, identity.streamSocketPort(true));
        assertEquals(hostPort, identity.streamSocketPort(false));
        assertEquals(hostPort, identity.getStreamPort());
        if (preview) {
            assertEquals(15000, BuildConfig.WBEAM_STREAM_PORT);
            assertEquals(15001, BuildConfig.WBEAM_CONTROL_PORT);
            assertEquals("127.0.0.1", BuildConfig.WBEAM_API_HOST);
            assertEquals("127.0.0.1", BuildConfig.WBEAM_STREAM_HOST);
        }
    }

    @Test public void sameSessionComparesSerialAndPort() {
        SessionIdentity identity = SessionIdentity.fromLaunch("A1", 5002, null);
        assertTrue(identity.sameSession(SessionIdentity.builtIn("A1", 5002)));
        assertFalse(identity.sameSession(SessionIdentity.fromLaunch("A1", 5003, null)));
        assertFalse(identity.sameSession(SessionIdentity.fromLaunch("A2", 5002, null)));
        assertFalse(identity.sameSession(null));
    }

    @Test
    public void theTouchKeyStaysOutOfQueries() {
        String key = "00112233445566778899aabbccddeeff";
        SessionIdentity identity = SessionIdentity.fromLaunch("A1", 5002, key);
        assertEquals(key, identity.getTouchKey());
        assertFalse(identity.appendTo("/start").contains(key));
        // A new key for the same device and port is still the same session.
        assertTrue(identity.sameSession(SessionIdentity.fromLaunch("A1", 5002, null)));
        for (String bad : new String[]{null, "", "0011", key + "0", key.replace('f', 'g')}) {
            assertEquals("", SessionIdentity.fromLaunch("A1", 5002, bad).getTouchKey());
        }
    }
}
