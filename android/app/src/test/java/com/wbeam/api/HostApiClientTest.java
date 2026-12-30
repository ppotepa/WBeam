package com.wbeam.api;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import org.json.JSONObject;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.Charset;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.CopyOnWriteArrayList;

/** What the app sends to the daemon, and what it makes of a refusal. */
public class HostApiClientTest {
    private static final String KEY = "00112233445566778899aabbccddeeff";

    private final List<String> requests = new CopyOnWriteArrayList<>();
    private volatile String answer = "200 OK";
    private ServerSocket server;
    private SessionIdentity before;

    @Before public void aDaemon() throws IOException {
        server = new ServerSocket(0, 10, InetAddress.getByName("127.0.0.1"));
        new Thread(this::serve).start();
        before = HostApiClient.getSessionIdentity();
        HostApiClient.base = "http://127.0.0.1:" + server.getLocalPort();
        HostApiClient.setSessionIdentity(SessionIdentity.fromLaunch("TESTPAD1", 5002, KEY));
    }

    @After public void gone() throws IOException {
        server.close();
        HostApiClient.base = HostApiClient.API_BASE;
        HostApiClient.setSessionIdentity(before);
    }

    private void serve() {
        while (true) {
            try (Socket client = server.accept()) {
                BufferedReader in = new BufferedReader(new InputStreamReader(
                        client.getInputStream(), Charset.forName("US-ASCII")));
                StringBuilder head = new StringBuilder();
                int length = 0;
                for (String line = in.readLine(); line != null && !line.isEmpty(); line = in.readLine()) {
                    head.append(line).append('\n');
                    if (line.toLowerCase(Locale.US).startsWith("content-length:")) {
                        length = Integer.parseInt(line.substring(15).trim());
                    }
                }
                while (length > 0 && in.read() >= 0) {
                    length--;
                }
                requests.add(head.toString());
                String body = "{\"state\":\"STREAMING\"}";
                client.getOutputStream().write(("HTTP/1.1 " + answer + "\r\nContent-Length: " + body.length()
                        + "\r\nConnection: close\r\n\r\n" + body).getBytes("US-ASCII"));
            } catch (IOException closed) {
                return;
            }
        }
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
            assertTrue(requests.get(i), requests.get(i).startsWith(wanted[i]));
            assertTrue(requests.get(i), requests.get(i).contains("Authorization: Bearer " + KEY + "\n"));
        }
        assertTrue(requests.get(3), requests.get(3).startsWith("GET /health "));
        assertFalse(requests.get(3).contains("Authorization"));
    }

    @Test public void aRefusedKeyIsAComputerThatIsThereAndIdle() throws Exception {
        answer = "401 Unauthorized";
        assertEquals("IDLE", HostApiClient.getStatus().getString("state"));
        answer = "500 Internal Server Error";
        try {
            HostApiClient.getStatus();
            fail("a broken daemon is no idle one");
        } catch (IOException expected) {
            assertTrue(expected.getMessage(), expected.getMessage().startsWith("HTTP 500"));
        }
    }
}
