package com.wbeam.api;

import org.json.JSONObject;
import org.junit.Test;

import okhttp3.Request;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;

public class HostApiClientTest {
    @Test public void queuedMetricsNeverFollowAChangedSession() throws Exception {
        SessionIdentity old = HostApiClient.getSessionIdentity();
        SessionIdentity source = SessionIdentity.fromLaunch("adb-ONE (2)._adb-tls-connect._tcp", 25002,
                "00112233445566778899aabbccddeeff");
        try {
            HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TWO", 25003, null));
            JSONObject sample = new JSONObject().put("present_fps", 60);
            // Stale telemetry is discarded before creating a network request.
            HostApiClient.postClientMetrics(source, sample);
            Request request = HostApiClient.buildRequest(source, "POST", "/v1/client-metrics", sample);
            assertEquals("25002", request.url().queryParameter("stream_port"));
            assertEquals(source.getSerial(), request.url().queryParameter("serial"));
            assertNull(request.url().queryParameter("wbeam_touch_key"));
        } finally {
            HostApiClient.setSessionIdentity(old);
        }
    }
}
