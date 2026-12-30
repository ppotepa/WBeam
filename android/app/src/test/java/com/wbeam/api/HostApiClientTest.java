package com.wbeam.api;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;

import java.io.IOException;

/** What the app sends to the daemon, and what it makes of a refusal. */
public class HostApiClientTest {
    private static final String KEY = "00112233445566778899aabbccddeeff";
    /** hex(HMAC-SHA256(KEY, "api")), the first half: what the service compares. */
    private static final String TOKEN = "dbe1375568caf4e28bce5dc482d57efc";

    private FakeDaemon daemon;
    private SessionIdentity before;

    @Before public void aDaemon() throws IOException {
        daemon = new FakeDaemon();
        before = HostApiClient.getSessionIdentity();
        HostApiClient.base = daemon.url();
        HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TESTPAD1", 5002, KEY));
    }

    @After public void gone() throws IOException {
        daemon.close();
        HostApiClient.base = HostApiClient.API_BASE;
        HostApiClient.setSessionIdentity(before);
    }

    @Test public void theKeyOpensStatusMetricsAndStopButIsNotSentToHealth() throws Exception {
        HostApiClient.getStatus();
        HostApiClient.postClientMetrics(new JSONObject());
        HostApiClient.stop();
        HostApiClient.getHealth();
        String[] wanted = {"GET /status?stream_port=5002&serial=TESTPAD1 ",
                "POST /v1/client-metrics?stream_port=5002&serial=TESTPAD1 ",
                "POST /stop?stream_port=5002&serial=TESTPAD1 "};
        for (int i = 0; i < wanted.length; i++) {
            String request = daemon.requests.get(i);
            assertTrue(request, request.startsWith(wanted[i]));
            assertTrue(request, request.contains("Authorization: Bearer " + TOKEN + "\n"));
            assertFalse(request, request.contains(KEY));
        }
        String health = daemon.requests.get(3);
        assertTrue(health, health.startsWith("GET /health "));
        assertFalse(health.contains("Authorization"));
    }

    @Test public void queuedMetricsNeverFollowAChangedSessionOrKey() throws Exception {
        SessionIdentity source = HostApiClient.getSessionIdentity();
        JSONObject sample = new JSONObject().put("present_fps", 60);
        HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("SECOND", 25002, KEY));
        HostApiClient.postClientMetrics(source, sample);
        HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TESTPAD1", 5002,
                "ffeeddccbbaa99887766554433221100"));
        HostApiClient.postClientMetrics(source, sample);
        assertTrue(daemon.requests.isEmpty());
        HostApiClient.postClientMetrics(HostApiClient.getSessionIdentity(), sample);
        assertEquals(1, daemon.requests.size());
        assertFalse(daemon.requests.get(0).contains(TOKEN));
    }

    @Test public void aQueuedStopCannotStopANewLaunchOnTheSamePort() throws Exception {
        SessionIdentity source = HostApiClient.getSessionIdentity();
        HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TESTPAD1", 5002,
                "ffeeddccbbaa99887766554433221100"));
        assertNull(HostApiClient.stop(source));
        assertTrue(daemon.requests.isEmpty());
        HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TESTPAD1", 5002, KEY));
        HostApiClient.stop(source);
        assertEquals(1, daemon.requests.size());
        assertTrue(daemon.requests.get(0).contains("Authorization: Bearer " + TOKEN));
    }

    @Test public void aRefusedKeyIsAComputerThatIsThereAndIdle() throws Exception {
        daemon.answer = "401 Unauthorized";
        assertEquals("IDLE", HostApiClient.getStatus().getString("state"));
        daemon.answer = "500 Internal Server Error";
        try {
            HostApiClient.getStatus();
            fail("a broken daemon is no idle one");
        } catch (IOException expected) {
            assertTrue(expected.getMessage(), expected.getMessage().startsWith("HTTP 500"));
        }
    }
}
